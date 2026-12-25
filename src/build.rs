//! Embeds build identification into the crate:
//! - `SWQOLS_GIT`: short commit hash (or `$SHA` if set), as `dirty.<commit>` if tracked files have
//!   uncommitted changes (dot-separated, so each part is a valid semver identifier). Empty if git
//!   isn't available.
//! - `SWQOLS_BUILD_HASH`: 8 hex digits hashed from the contents of `src/`, `Cargo.toml` and
//!   `Cargo.lock`, so two builds from different sources show different hashes even without a
//!   commit in between (handy when re-injecting dev builds).
//! - `SWQOLS_VERSION`: the full version string: the package version with
//!   `git.<commit>.<build hash>` added as semver build metadata (after the package version's `+`,
//!   or a new one), e.g. `0.4.0+XG-JEB.git.d650ffa.06e23bcf`, or
//!   `0.4.0+XG-JEB.git.dirty.d650ffa.06e23bcf` with uncommitted changes. `git.<commit>` is left
//!   out without git. Everything after `+` is dot-separated identifiers, so it stays valid semver
//!   and never turns into a pre-release. It's
//!   also written to `version.txt` next to the built DLL.
//! - `mod.ini` next to the built DLL: the manifest that makes the DLL a mod of the swml mod
//!   loader (see `swml.rs`), with the package version. A swml install is a folder `swqols`
//!   holding it and `swqols.dll`.
//!
//! - `swqols_private` (cfg): set when `private/mod.rs` exists, so `lib.rs` includes the private
//!   tweaks. That folder is a separate repository, ignored by the public one; without it the
//!   suite builds without them. A build with them gets `.private` on the end of its version.
//!   Setting `SWQOLS_NO_PRIVATE` (to anything but `0`) leaves them out even with the folder there.
//!
//! It also collects every translatable string in `src/` (and `private/`) into `$OUT_DIR/lang_template.csv`, which
//! `i18n.rs` embeds and writes out as the template for translators. A string counts when it's a
//! plain literal passed straight to one of [`TRANSLATED_CALLS`].

use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

fn fnv1a(mut hash: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    hash
}

fn collect_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_files(&path, out);
        } else {
            out.push(path);
        }
    }
}

/// Calls whose first argument, when it's a string literal, is text shown to the user:
/// `i18n::tr`, `tr1`, `trf` and `mark`, and the setting builders and tweak categories, which are
/// translated where they're drawn. The `bool` says whether the name has to start a word (so `tr(` doesn't
/// match `attr(`).
const TRANSLATED_CALLS: &[(&str, bool)] = &[
    ("tr(", true),
    ("tr1(", true),
    ("trf(", true),
    ("mark(", true),
    (".toggle(", false),
    (".slider(", false),
    (".tooltip(", false),
    ("set_category(Some(", false),
];

/// The string literal starting at `chars[at]` (which must be its opening quote), unescaped.
/// `None` if it isn't a well-formed plain literal.
fn string_literal(chars: &[char], at: usize) -> Option<String> {
    let mut out = String::new();
    let mut i = at + 1;
    loop {
        match *chars.get(i)? {
            '"' => return Some(out),
            '\\' => {
                i += 1;
                match *chars.get(i)? {
                    'n' => out.push('\n'),
                    't' => out.push('\t'),
                    'r' => out.push('\r'),
                    '0' => out.push('\0'),
                    '\\' => out.push('\\'),
                    '"' => out.push('"'),
                    '\'' => out.push('\''),
                    // line continuation: the line break and the next line's indentation vanish
                    '\n' | '\r' => {
                        while chars.get(i + 1).is_some_and(|c| c.is_whitespace()) {
                            i += 1;
                        }
                    },
                    'u' => {
                        let close = (i..chars.len()).find(|&k| chars[k] == '}')?;
                        let hex: String = chars[i + 2..close].iter().filter(|&&c| c != '_').collect();
                        out.push(char::from_u32(u32::from_str_radix(&hex, 16).ok()?)?);
                        i = close;
                    },
                    'x' => {
                        let hex: String = chars.get(i + 1..i + 3)?.iter().collect();
                        out.push(char::from(u8::from_str_radix(&hex, 16).ok()?));
                        i += 2;
                    },
                    _ => return None,
                }
            },
            c => out.push(c),
        }
        i += 1;
    }
}

/// Every translatable string in `source` (see [`TRANSLATED_CALLS`]).
fn translatable_strings(source: &str, out: &mut BTreeSet<String>) {
    let chars: Vec<char> = source.chars().collect();
    for start in 0..chars.len() {
        for &(call, word_start) in TRANSLATED_CALLS {
            let call: Vec<char> = call.chars().collect();
            if !chars[start..].starts_with(&call) {
                continue;
            }
            if word_start && start > 0 && (chars[start - 1].is_alphanumeric() || chars[start - 1] == '_') {
                continue;
            }
            let mut at = start + call.len();
            while chars.get(at).is_some_and(|c| c.is_whitespace()) {
                at += 1;
            }
            if chars.get(at) == Some(&'"') {
                if let Some(text) = string_literal(&chars, at) {
                    if !text.trim().is_empty() {
                        out.insert(text);
                    }
                }
            }
        }
    }
}

/// `text` as a field of a language file: line breaks as `\n`, quoted if it needs to be.
fn csv_field(text: &str) -> String {
    let escaped = text.replace('\\', "\\\\").replace('\n', "\\n");
    if escaped.contains([',', '"']) || escaped.starts_with(' ') || escaped.ends_with(' ') {
        format!("\"{}\"", escaped.replace('"', "\"\""))
    } else {
        escaped
    }
}

/// The template language file: every translatable string with an empty translation.
fn language_template(files: &[PathBuf]) -> String {
    let mut strings = BTreeSet::new();
    for file in files {
        let is_source = file.extension().is_some_and(|e| e == "rs");
        // these two only talk about the calls
        let skipped = file.file_name().is_some_and(|n| n == "i18n.rs" || n == "build.rs");
        if is_source && !skipped {
            if let Ok(source) = fs::read_to_string(file) {
                translatable_strings(&source, &mut strings);
            }
        }
    }
    let mut csv = String::from("en,local\n@language,\n");
    for text in &strings {
        csv.push_str(&csv_field(text));
        csv.push_str(",\n");
    }
    csv
}

/// The swml mod manifest (`mod.ini`). swml reads `[mod]`: `id` must be the folder's name;
/// `multiplayer=local` says only this PC needs the mod, so it doesn't stand in the way of joining
/// a game; `server=off` keeps it out of dedicated servers; `api=1` is the swml API version the
/// suite needs (it uses only the v1 table).
fn swml_manifest(package: &str) -> String {
    // swml compares versions; the build metadata after `+` isn't part of one
    let version = package.split('+').next().unwrap_or(package);
    let authors = std::env::var("CARGO_PKG_AUTHORS").unwrap_or_default().replace(':', ", ");
    format!(
        "[mod]\n\
         id=swqols\n\
         name=swQolSuite\n\
         version={version}\n\
         author={authors}\n\
         summary=Quality-of-life tweaks for the workbench, menus and loading.\n\
         dll=swqols.dll\n\
         api=1\n\
         multiplayer=local\n\
         server=off\n\
         default_enabled=1\n"
    )
}

fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(args).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

fn main() {
    let root = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());

    // private tweaks
    let no_private = std::env::var_os("SWQOLS_NO_PRIVATE").is_some_and(|v| !v.is_empty() && v != "0");
    let private = !no_private && root.join("private").join("mod.rs").is_file();
    println!("cargo::rustc-check-cfg=cfg(swqols_private)");
    if private {
        println!("cargo:rustc-cfg=swqols_private");
    }

    // content hash
    let mut files = vec![root.join("Cargo.toml"), root.join("Cargo.lock")];
    collect_files(&root.join("src"), &mut files);
    if private {
        collect_files(&root.join("private"), &mut files);
        // only its sources: it may also hold scripts, logs and crash dumps
        files.retain(|f| !f.starts_with(root.join("private")) || f.extension().is_some_and(|e| e == "rs"));
    }
    files.sort();
    let mut hash = FNV_OFFSET;
    for file in &files {
        let rel = file.strip_prefix(&root).unwrap_or(file);
        // normalize separators so Windows and Linux builds of the same tree agree
        hash = fnv1a(hash, rel.to_string_lossy().replace('\\', "/").as_bytes());
        hash = fnv1a(hash, &[0]);
        if let Ok(contents) = fs::read(file) {
            hash = fnv1a(hash, &contents);
        }
        hash = fnv1a(hash, &[0]);
    }
    let folded = (hash >> 32) ^ (hash & 0xffff_ffff);
    println!("cargo:rustc-env=SWQOLS_BUILD_HASH={folded:08x}");

    // git commit
    let commit = std::env::var("SHA")
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(|| git(&["rev-parse", "--short", "HEAD"]));
    let git_str = commit.map_or_else(String::new, |c| {
        let dirty = git(&["status", "--porcelain", "--untracked-files=no"])
            .is_some_and(|s| !s.is_empty());
        if dirty { format!("dirty.{c}") } else { c }
    });
    println!("cargo:rustc-env=SWQOLS_GIT={git_str}");

    // full version string
    let package = std::env::var("CARGO_PKG_VERSION").unwrap();
    let mut meta = Vec::new();
    if !git_str.is_empty() {
        meta.push(format!("git.{git_str}"));
    }
    meta.push(format!("{folded:08x}"));
    if private {
        meta.push("private".to_owned());
    }
    // build metadata: continue the package version's, or start it
    let separator = if package.contains('+') { '.' } else { '+' };
    let version = format!("{package}{separator}{}", meta.join("."));
    println!("cargo:rustc-env=SWQOLS_VERSION={version}");
    // The DLL lands in `<target>/<profile>`; OUT_DIR is somewhere under its `build` directory:
    // `build/<pkg>-<hash>/out` with the old layout, `build/<pkg>/<hash>/out` with Cargo's newer
    // build-dir layout. So use the parent of the nearest `build` ancestor rather than a fixed depth.
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    fs::write(out_dir.join("lang_template.csv"), language_template(&files)).expect("couldn't write lang_template.csv");
    let profile_dir = out_dir
        .ancestors()
        .find(|p| p.file_name().is_some_and(|n| n == "build"))
        .and_then(Path::parent);
    match profile_dir {
        Some(dir) => {
            if let Err(e) = fs::write(dir.join("version.txt"), format!("{version}\n")) {
                println!("cargo:warning=couldn't write version.txt: {e}");
            }
            if let Err(e) = fs::write(dir.join("mod.ini"), swml_manifest(&package)) {
                println!("cargo:warning=couldn't write mod.ini: {e}");
            }
        },
        None => println!("cargo:warning=couldn't find the profile directory for version.txt in {}", out_dir.display()),
    }

    println!("cargo:rerun-if-env-changed=SHA");
    println!("cargo:rerun-if-env-changed=SWQOLS_NO_PRIVATE");
    println!("cargo:rerun-if-changed=src");
    // also notices the folder appearing or going away
    println!("cargo:rerun-if-changed=private");
    println!("cargo:rerun-if-changed=Cargo.toml");
    println!("cargo:rerun-if-changed=Cargo.lock");
    for git_file in [".git/HEAD", ".git/index", ".git/refs/heads"] {
        if root.join(git_file).exists() {
            println!("cargo:rerun-if-changed={git_file}");
        }
    }
}
