//! Choosing which `swqols-<version>.dll` the injector loads.
//!
//! Candidates are ranked: names whose `<version>` is a semantic version first (highest version
//! wins), then any other `swqols-<something>.dll` (last in alphabetical order wins), then a
//! plain `swqols.dll`.

use std::cmp::Ordering;

/// What a DLL file name says about its version. Ordered worst to best.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Rank {
    /// `swqols.dll`
    Plain,
    /// `swqols-<something>.dll`, where the something isn't a semantic version (lowercased)
    Named(String),
    /// `swqols-<semver>.dll`
    Version(Version),
}

/// The rank of the file called `name`, or `None` if it isn't one of the suite's DLLs.
/// Both `swqols` and `swqol` are accepted as the prefix, in any case.
#[must_use]
pub fn rank(name: &str) -> Option<Rank> {
    let lower = name.to_ascii_lowercase();
    let stem = lower.strip_suffix(".dll")?;
    let rest = stem.strip_prefix("swqols").or_else(|| stem.strip_prefix("swqol"))?;
    if rest.is_empty() {
        return Some(Rank::Plain);
    }
    let tag = rest.strip_prefix('-')?;
    if tag.is_empty() {
        return None;
    }
    Some(Version::parse(tag).map_or_else(|| Rank::Named(tag.to_owned()), Rank::Version))
}

/// Whether a module loaded in the game called `name` is a copy of the suite.
#[must_use]
pub fn is_suite_dll(name: &str) -> bool {
    rank(name).is_some()
}

/// A semantic version (<https://semver.org>): `major.minor.patch[-pre][+build]`.
#[derive(Debug, PartialEq, Eq)]
pub struct Version {
    core: [u64; 3],
    pre: Vec<String>,
    build: String,
}

impl Version {
    /// Parses `text`; a leading `v` is allowed.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.strip_prefix('v').unwrap_or(text);
        let (text, build) = text.split_once('+').map_or((text, ""), |(a, b)| (a, b));
        let (core, pre) = text.split_once('-').map_or((text, None), |(a, b)| (a, Some(b)));

        let mut numbers = core.split('.').map(number);
        let core = [numbers.next()??, numbers.next()??, numbers.next()??];
        if numbers.next().is_some() {
            return None;
        }

        let valid = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
        let pre: Vec<String> = pre.map_or_else(Vec::new, |p| p.split('.').map(str::to_owned).collect());
        if !pre.iter().all(|p| valid(p)) || (!build.is_empty() && !build.split('.').all(valid)) {
            return None;
        }
        Some(Self { core, pre, build: build.to_owned() })
    }
}

/// A numeric identifier: digits only.
fn number(text: &str) -> Option<u64> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// Pre-release identifiers: numbers compare as numbers and sort below words.
fn cmp_pre(a: &str, b: &str) -> Ordering {
    match (number(a), number(b)) {
        (Some(a), Some(b)) => a.cmp(&b),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => a.cmp(b),
    }
}

impl Ord for Version {
    /// Semver precedence. Build metadata has none, so it only breaks ties (alphabetically), to
    /// make the choice between two builds of one version the same every time.
    fn cmp(&self, other: &Self) -> Ordering {
        self.core
            .cmp(&other.core)
            .then_with(|| match (self.pre.is_empty(), other.pre.is_empty()) {
                (true, true) => Ordering::Equal,
                // a release is newer than its pre-releases
                (true, false) => Ordering::Greater,
                (false, true) => Ordering::Less,
                (false, false) => {
                    let fields = self.pre.iter().zip(&other.pre).map(|(a, b)| cmp_pre(a, b));
                    fields
                        .into_iter()
                        .find(|o| o.is_ne())
                        .unwrap_or_else(|| self.pre.len().cmp(&other.pre.len()))
                },
            })
            .then_with(|| self.build.cmp(&other.build))
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn best<'a>(names: &[&'a str]) -> &'a str {
        names.iter().copied().filter(|n| rank(n).is_some()).max_by_key(|n| rank(n)).unwrap()
    }

    #[test]
    fn ranks() {
        assert_eq!(rank("swqols.dll"), Some(Rank::Plain));
        assert_eq!(rank("SWQOLS.DLL"), Some(Rank::Plain));
        assert_eq!(rank("swqols-nightly.dll"), Some(Rank::Named("nightly".into())));
        assert!(matches!(rank("swqol-0.4.0.dll"), Some(Rank::Version(_))));
        assert!(matches!(rank("swqols-v1.2.3-rc.1+git.abc.dll"), Some(Rank::Version(_))));
        assert_eq!(rank("swqols-inject.exe"), None);
        assert_eq!(rank("swqolsuite.dll"), None);
        assert_eq!(rank("swqols-.dll"), None);
        assert_eq!(rank("other.dll"), None);
        // not semver: two parts, a leading zero is fine but a letter in the core is not
        assert!(matches!(rank("swqols-0.4.dll"), Some(Rank::Named(_))));
        assert!(matches!(rank("swqols-1.2.x.dll"), Some(Rank::Named(_))));
        assert!(matches!(rank("swqols-20261205-101500.dll"), Some(Rank::Named(_))));
    }

    #[test]
    fn newest_wins() {
        assert_eq!(best(&["swqols-0.4.0.dll", "swqols-0.10.0.dll", "swqols-0.9.9.dll"]), "swqols-0.10.0.dll");
        assert_eq!(best(&["swqols-1.0.0-rc.1.dll", "swqols-1.0.0.dll"]), "swqols-1.0.0.dll");
        assert_eq!(best(&["swqols-1.0.0-rc.2.dll", "swqols-1.0.0-rc.10.dll"]), "swqols-1.0.0-rc.10.dll");
        assert_eq!(best(&["swqols-1.0.0-alpha.dll", "swqols-1.0.0-alpha.1.dll"]), "swqols-1.0.0-alpha.1.dll");
        assert_eq!(best(&["swqols-1.0.0-1.dll", "swqols-1.0.0-beta.dll"]), "swqols-1.0.0-beta.dll");
        // semver beats anything else, which beats the plain name
        assert_eq!(best(&["swqols-zzz.dll", "swqols-0.0.1.dll", "swqols.dll"]), "swqols-0.0.1.dll");
        assert_eq!(best(&["swqols.dll", "swqols-abc.dll", "swqols-abd.dll"]), "swqols-abd.dll");
        assert_eq!(best(&["swqols.dll", "readme.txt"]), "swqols.dll");
        // build metadata only breaks ties
        assert_eq!(best(&["swqols-0.4.0+b.dll", "swqols-0.4.1+a.dll"]), "swqols-0.4.1+a.dll");
        assert_eq!(best(&["swqols-0.4.0+a.dll", "swqols-0.4.0+b.dll"]), "swqols-0.4.0+b.dll");
    }
}
