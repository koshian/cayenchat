# WinGet manifests

CayenChat is offered to WinGet as the package `Koshian.CayenChat` (the community
repository [microsoft/winget-pkgs](https://github.com/microsoft/winget-pkgs)). The
manifests install the version-pinned **final release** ZIPs
(`cayenchat-<version>-windows-x86_64.zip` and `-windows-arm64.zip`) as a *portable*
package: WinGet unpacks the whole ZIP (`locales/`, licenses, and the translation
files when the release has them) into its per-user packages folder and links
`cayenchat.exe` as the command `cayenchat`. Each architecture depends on the
Microsoft package `Microsoft.VCRedist.2015+.x64` / `.arm64` for the VC++ runtime
(`VCRUNTIME140.dll`, `MSVCP140.dll`, `VCRUNTIME140_1.dll`); no DLL is bundled and
the CRT is not linked statically. The rolling `beta` release and test builds are
never submitted, because their files change under a fixed URL and the pinned hash
would stop matching.

Nothing here submits anything: no automatic pull request, no credentials. A
maintainer submits the files.

## Generate and check (any OS with bash, curl and Node.js)

```sh
scripts/winget/generate.sh 1.2.0 target/tmp/winget [MIN_VCREDIST]
```

It reads `SHA256SUMS` of the release `v<version>` (refusing pre-releases) and writes
`target/tmp/winget/manifests/k/Koshian/CayenChat/<version>/`. Compare the hashes with the
ZIPs you downloaded (`sha256sum`; WinGet writes them in upper case), then check the
schema (the npm packages go into a scratch folder, not the repository):

```sh
mkdir -p target/tmp/npm && (cd target/tmp/npm && npm i ajv@8 js-yaml@4)
(cd target/tmp/npm && node ../../../scripts/winget/validate-schema.mjs \
  ../winget/manifests/k/Koshian/CayenChat/<version>)
```

On Windows, also run what the winget-pkgs checks run (needs a WinGet client and,
for the install, administrator rights for `--enable-local-manifest`):

```powershell
winget validate --manifest <dir>
winget settings --enable LocalManifestFiles
winget install --manifest <dir>
```

## Submit (first time and each release)

1. Publish the final release (`release.yml`) first.
2. Generate the manifests as above for that version.
3. Fork `microsoft/winget-pkgs`, copy `manifests/k/Koshian/CayenChat/<version>/` into it
   and open a pull request titled `New package: Koshian.CayenChat version <version>`
   (`New version: ...` for later releases). Its validation pipeline installs the package.
4. After it is merged and `winget show Koshian.CayenChat` lists the version, update the
   README's WinGet note.

## VC++ runtime minimum

The ZIP is built on the `windows-latest` / `windows-11-arm` runners with their current
MSVC toolset (the "Record the MSVC toolset version" step of `package.yml`; x64 also
needs `MSVCP140.dll` and `VCRUNTIME140_1.dll`). An older installed runtime cannot run a
binary built with a newer STL. Pass the redistributable version that matches the
toolset as `MIN_VCREDIST` (`14.<toolset minor>.<build>.0`; an older
`Microsoft.VCRedist.2015+.*` is then upgraded by WinGet instead of being taken as
installed), and check on a machine that has an older runtime. `winget show
Microsoft.VCRedist.2015+.x64 --versions` lists what WinGet provides.

## Uninstall and upgrade

`winget uninstall Koshian.CayenChat` removes the unpacked files and the `cayenchat`
link; the settings and logs live outside the package folder and stay, and the shared
VC++ runtime is not removed. An upgrade replaces the files with those of the new ZIP.

## Verification status

Done from Linux only: manifest generation, hashes against the ZIPs, JSON schema,
and the imported DLLs of the 1.2.0 x64 `cayenchat.exe`. Not done (no Windows or
ARM64 machine was available): `winget validate`, installation from the local
manifest, a machine without the runtime, an older installed runtime, launch,
translation and Japanese display on x64 and ARM64, upgrade and uninstall. Do not
describe the package as verified, or as published, until someone has.
