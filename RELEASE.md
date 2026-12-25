# Making a release

A release of `CircuitButKerbin/sw-qol-suite` is built by GitHub, not on your machine. Pushing a
version tag makes the [Autobuild workflow](.github/workflows/autobuild.yml) build the suite,
attest the files and create a **draft** release with the zip attached. You then check the zip,
add your GPG signature and publish.

A published release has two independent proofs:

| Proof | Says | Made by |
|---|---|---|
| GitHub artifact attestation | the file was built by this repository's workflow from the tagged commit | the workflow |
| `.asc` signature next to the zip | a maintainer checked that file and vouches for it | you, with your GPG key |

You need the [GitHub CLI](https://cli.github.com) (`gh auth login` done), push access, and a GPG
key that git is set up to sign with (`git config user.signingkey`).

The commands below use `0.4.2` as the example version.

## 1. Prepare the release branch

Releases are made from a `vX.Y.x` branch, never from `nightly`.

1. For a new minor version (`0.4.0`), branch `v0.4.x` off `nightly`. For a patch (`0.4.2`), use the
   `v0.4.x` branch there is, with the bug fixes cherry-picked over from `nightly`
   (`git cherry-pick -x`).
2. On `v0.4.x`, in one commit:
   - Set `version` in `Cargo.toml` (and `Cargo.lock`). The part before `+` must be the version you
     are releasing (`0.4.2+XG-JEB` for `v0.4.2`); the workflow refuses a tag that doesn't match.
   - In `CHANGELOG.md`, move the entries under `[Unreleased]` to a `## [0.4.2] - <date>` heading.
3. Push `v0.4.x`, and wait for the Autobuild run on that push to pass.
4. On `nightly`, give the changelog the same heading. After a new minor version, also set `version`
   to the next nightly (`0.5.0-nightly+XG-JEB`).

## 2. Tag

On `v0.4.x`, at the version bump commit:

```sh
git tag -s v0.4.2 -m "v0.4.2"
git push origin v0.4.2
```

`-s` signs the tag with your GPG key. The tag is `v` plus the version, nothing else.

## 3. Wait for the draft

```sh
gh run watch -R CircuitButKerbin/sw-qol-suite
```

When the run finishes there is a draft release `v0.4.2` with `swQolSuite-0.4.2.zip`. Drafts are
only visible to maintainers.

## 4. Check the zip and sign it

Sign the file GitHub built, never one built locally.

```sh
mkdir release-0.4.2 && cd release-0.4.2
gh release download v0.4.2 -R CircuitButKerbin/sw-qol-suite -p '*.zip'

# built by the workflow, from this repository?
gh attestation verify swQolSuite-0.4.2.zip -R CircuitButKerbin/sw-qol-suite

# your signature
gpg --armor --detach-sign swQolSuite-0.4.2.zip
gh release upload v0.4.2 swQolSuite-0.4.2.zip.asc -R CircuitButKerbin/sw-qol-suite
```

Only sign if the attestation check passes. It is also worth unpacking the zip and injecting that
build once before publishing.

## 5. Publish

Edit the generated notes on the release page if needed (the changelog section is a good base),
then:

```sh
gh release edit v0.4.2 --draft=false -R CircuitButKerbin/sw-qol-suite
```

## Checking a published release

What a user (or you, afterwards) can run on a download:

```sh
gh attestation verify swQolSuite-0.4.2.zip -R CircuitButKerbin/sw-qol-suite
gpg --verify swQolSuite-0.4.2.zip.asc swQolSuite-0.4.2.zip
```

The attestation also covers the DLL and the injector inside the zip. The GPG check needs the
maintainer's public key imported.

## If something goes wrong

- **The run fails on "Check the tag matches the package version".** The tag and `Cargo.toml`
  disagree. Fix `Cargo.toml` on the release branch, then move the tag (below).
- **The draft is wrong, or the build failed.** Nothing is public yet. Delete the draft and the
  tag, fix the release branch, and tag again:

  ```sh
  gh release delete v0.4.2 -R CircuitButKerbin/sw-qol-suite --yes
  git push origin :refs/tags/v0.4.2
  git tag -d v0.4.2
  ```

- **The release is already published.** Don't replace its files: people may have verified the
  old ones. Release a new patch version instead.
