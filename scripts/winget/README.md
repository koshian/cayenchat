# WinGet manifests

Use `Koshian.CayenChat` when submitting CayenChat to the community repository
[microsoft/winget-pkgs](https://github.com/microsoft/winget-pkgs). The
manifests install the version-pinned **final release** ZIPs
(`cayenchat-<version>-windows-x86_64.zip` and `-windows-arm64.zip`) as a *portable*
package: WinGet unpacks the whole ZIP (`locales/`, licenses, and the translation
files when the release has them) into its per-user packages folder and links
`cayenchat.exe` as the command `cayenchat`. Each architecture depends on the
Microsoft package `Microsoft.VCRedist.2015+.x64` / `.arm64` for the VC++ runtime
(`VCRUNTIME140.dll`, `MSVCP140.dll`, `VCRUNTIME140_1.dll`); no DLL is bundled and
the CRT is not linked statically. The rolling `beta` release and test builds are
never submitted, because their files change under a fixed URL and the pinned hash
would stop matching. The installer manifest has no `Scope`: `winget validate` warns
about one on a portable installer.

Nothing here submits anything: no automatic pull request, no credentials. A
maintainer submits the files.

## Generate and check (any OS with bash, curl and Node.js)

```sh
scripts/winget/generate.sh <version> target/tmp/winget <MIN_VCREDIST>
scripts/winget/test-generate.sh   # offline test of the generator
```

`MIN_VCREDIST` is required (see "VC++ runtime minimum"). The script reads `SHA256SUMS`
of the release `v<version>` (refusing pre-releases) and writes
`target/tmp/winget/manifests/k/Koshian/CayenChat/<version>/`. `ReleaseDate` comes from
the GitHub API and is left out when that fails. Compare the hashes with the
ZIPs you downloaded (`sha256sum`; WinGet writes them in upper case), then check the
schema (the npm packages go into a scratch folder, not the repository):

```sh
mkdir -p target/tmp/npm && (cd target/tmp/npm && npm i ajv@8 js-yaml@4)
(cd target/tmp/npm && node ../../../scripts/winget/validate-schema.mjs \
  ../winget/manifests/k/Koshian/CayenChat/<version>)
```

On Windows, also run what the winget-pkgs checks run (needs a WinGet client and,
for the install, administrator rights to enable `LocalManifestFiles`):

```powershell
winget validate --manifest <dir>      # must succeed without warnings
winget settings --enable LocalManifestFiles
winget install --manifest <dir>
```

## Submit (first time and each release)

First submission, for v1.2.0:

```sh
scripts/winget/generate.sh 1.2.0 target/tmp/winget 14.52.37029.0
```

1. Publish the final release (`release.yml`) first.
2. Generate the manifests as above for that version.
3. Fork `microsoft/winget-pkgs`, copy `manifests/k/Koshian/CayenChat/<version>/` into it
   and open a pull request titled `New package: Koshian.CayenChat version <version>`
   (`New version: ...` for later releases). Its validation pipeline installs the package.
4. After it is merged and `winget show Koshian.CayenChat` lists the version, update the
   README's WinGet note.

## VC++ runtime minimum

An older installed runtime cannot run a binary built with a newer toolset, so the
dependency carries `MinimumVersion`, and WinGet upgrades an older
`Microsoft.VCRedist.2015+.*`.

For v1.2.0 the value is `14.52.37029.0`: both `cayenchat.exe` files (x64 and ARM64)
have linker version 14.52 in the PE header and build number 37029 in the Rich header
(the runner image of the release build carries that toolset), and winget-pkgs has
`Microsoft.VCRedist.2015+.x64` and `.arm64` at `14.52.37029.0`.

For a later release, decide it from the binaries, for both architectures, and use the
higher value that winget-pkgs offers for both:

- The "Record the MSVC toolset version" step of `package.yml` logs the toolset on the x64
  job only. For ARM64, read the linker version from the PE header of the released
  `cayenchat.exe` (`objdump -p cayenchat.exe | grep -i linker`, or `dumpbin /headers`)
  and the build number from the Rich header; the toolset directory name is
  `14.<minor>.<build>`.
- `winget show Microsoft.VCRedist.2015+.x64 --versions` (and `.arm64`) lists what WinGet
  provides.

## Windows test procedure

Use a clean Windows 11 VM per architecture (x64, and ARM64 on real hardware or a
VM), and a WinGet client. Build the local manifest from the final release ZIPs with the
command above; the manifest's URLs point at that release's ZIPs. Run
`winget settings --enable LocalManifestFiles` as administrator once.

Record in PowerShell before each scenario: the runtime version
(`winget list Microsoft.VCRedist.2015+.<arch>`), the package folder
(`$env:LOCALAPPDATA\Microsoft\WinGet\Packages\Koshian.CayenChat_*`), the command
(`Get-Command cayenchat`), and the settings and log folders CayenChat uses
(under `%APPDATA%` / `%LOCALAPPDATA%`; note their file names and sizes before and after).

1. **No runtime.** Uninstall the VC++ redistributable (or use a fresh image) and
   run `winget install --manifest <dir>`. Pass: the redistributable is installed first,
   `cayenchat` starts, the translation works and Japanese text is shown.
2. **Older runtime.** Install an older redistributable (for example 14.38) from
   Microsoft's archive, then install. Pass: WinGet upgrades it to at least `MIN_VCREDIST`
   and the program starts. Without `MinimumVersion` it would be left as is.
3. **Runtime already current.** Pass: nothing is reinstalled and the program starts.
4. **Upgrade.** Install the older version's local manifest, create a setting and a log,
   then run `winget upgrade --manifest <new-dir>`. The package folder should hold
   only the new files. Check that `cayenchat` still resolves and that settings and
   logs are untouched.
5. **Uninstall.** `winget uninstall --name CayenChat --exact` for a local install. Check that
   the package folder and the `cayenchat` link are gone and that settings, logs
   and the VC++ redistributable remain.
6. **Validation.** `winget validate --manifest <dir>` exits 0 with no warning.

A machine with development tools installed (Visual Studio, a CI runner image) does not
count for scenarios 1 and 2, since it already has the runtime.

## Start menu and updates

The portable package registers the `cayenchat` command. It does not create a Start
menu shortcut. To add one manually, use the path returned by
`(Get-Command cayenchat.exe).Source` in a new PowerShell session.

Submit a manifest for each final release. Once the new version appears in the
community source, users who installed from that source can run
`winget upgrade --id Koshian.CayenChat --exact --source winget`. CayenChat has no
built-in updater. A manually extracted ZIP is outside WinGet's management.

## Verification status

[Windows x64 and ARM64 runners](https://github.com/koshian/cayenchat/actions/runs/50201307022)
validated and installed the v1.2.0 local manifests with WinGet v1.30.320. Both
resolved the command and found the executable, Japanese locale file and license.
Neither found a CayenChat shortcut in the user or shared Start menu.

[Local upgrade and removal tests](https://github.com/koshian/cayenchat/actions/runs/50202502855)
on both architectures confirmed that upgrading from 1.1.0 to 1.2.0 changed the
executable hash and retained the command. Uninstalling removed the package folder
and the command. For these local installs, `winget list CayenChat` showed
an ID starting with `ARP\User\…`, so use the package name for removal.

[Launch and retention tests](https://github.com/koshian/cayenchat/actions/runs/50626475986)
on both architectures started 1.1.0 and 1.2.0, which exited with code 0 when their
window was closed, and got exit code 0 from `cayenchat translate --help` (1.2.0).
A settings file, the window layout and a placeholder log file were unchanged after
the upgrade and the removal, and the VC++ redistributable remained. A screenshot
showed Japanese text on x64 only (the ARM64 runner's desktop was covered by a
Windows setup screen).

The first submission,
[winget-pkgs#510035](https://github.com/microsoft/winget-pkgs/pull/510035), passed
the validation pipeline but was labeled `Validation-Executable-Error`, which only
a Windows Package Manager administrator can resolve. The package is not published
yet.

[Issue #1673](https://github.com/koshian/cayenchat/issues/1673) tracks clean-machine
runtime tests, Japanese display on ARM64, actual translation, and confirmation of
publication in the community source.
