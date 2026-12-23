# Releasing

Two kinds of release, both made by pushing a tag:

| Tag | What people see |
|---|---|
| `v0.2.0` | The newest release. Installed apps offer it to everyone |
| `v0.2.0-beta.1` | A "Pre-release" on the releases page. Installed apps offer it only to those who want betas |

## Steps

1. On `main`, with CI green, set the version everywhere at once (`cargo install cargo-edit` once):

   ```sh
   cargo set-version --workspace 0.2.0-beta.1
   ```

   The app and its installer take their version from `Cargo.toml`.
2. Open the previous release's books with the new build, on a copy, and check that they migrate.
3. Merge that change, then tag the merge commit and push the tag:

   ```sh
   git tag v0.2.0-beta.1
   git push origin v0.2.0-beta.1
   ```
4. The Release workflow builds installers for Windows, macOS and Linux into a **draft**. Nobody else sees it.
   Windows and macOS are signed in jobs of their own (see "Signing"). If one fails, the draft has no installer for that system.
   The last job signs the updates and adds `latest.json`. Without that file installed apps can only send people to the download page.
5. Download the Windows installer from the draft, install it, open books, start a chat. Do the same with the disk image on a Mac.
6. Write what changed under "What changed", in words an owner understands: installed apps show that part. Then press **Publish**. From that moment they offer the version, within a day.

A mistake in a published release is fixed by the next version. Do not replace files in a release people have downloaded.

A release that changes the database cannot be undone by installing the older one. Say so in its notes, and ask people to back up first.

## Betas

Every change with a migration, a new connector or a new agent ability goes out as a beta for about a week first. When nothing serious is reported, tag the same commit's successor without the suffix.

## Signing

**Building and signing are separate jobs.** The build runs code from hundreds of packages. The job that may sign downloads the finished app and runs only the bundler, without package scripts. Only the `release` environment holds what signing needs, and only `v*` tags may use it. Account names and IDs are secrets there too: they open nothing by themselves, but build logs are public.

Treat a change to `.github/signing`, the signing jobs or the `release` environment as you would a change to a password.

### Windows

Skutrix Inc signs with Azure Artifact Signing. `.github/signing/sign.ps1` signs one file.

- **No password or key is stored.** GitHub signs in to Azure as an app registration that Azure accepts only from the `release` environment of this repository (`AZURE_CLIENT_ID`, `AZURE_TENANT_ID`). It may sign with one certificate profile (`ARTIFACT_SIGNING_ENDPOINT`, `_ACCOUNT`, `_PROFILE`) and nothing else.
- A release uses about 8 signatures of the account's 5,000 a month.

To stop Windows signing at once, delete the role assignment of that app registration on the profile in the Azure portal.

### macOS

The app is signed with a "Developer ID Application" certificate of Skutrix Inc, then checked by Apple ("notarized"). Set it up once, and again when the certificate expires. It takes PowerShell 7.4 on Windows and `gh` signed in as an administrator of the repository:

1. Run `.github/signing/apple-setup.ps1`. It makes a private key and `skutrix-books.certSigningRequest` in `skutrix-apple-signing` in your user folder.
2. As the Account Holder, open [Certificates](https://developer.apple.com/account/resources/certificates/list), press **+**, choose **Developer ID Application**, and upload that request. Save the `.cer` in the same folder. Apple allows five of these certificates.
3. In [App Store Connect](https://appstoreconnect.apple.com/access/integrations/api), under Users and Access, Integrations, make a **team** key with the **Developer** role. Save `AuthKey_....p8` in the same folder. Apple lets you download it once. Copy the Issuer ID above the list.
4. Run `.github/signing/apple-setup.ps1 -Issuer <issuer ID>`. It checks the files, then puts the certificate, its password, the key and their IDs into the `release` environment as secrets.
5. Keep the `.p8` in a password manager, then delete the folder.

GitHub never shows a secret again, but a job in the `release` environment can read these. If one leaks, revoke the key in App Store Connect first. Revoking the certificate also stops apps signed with it from being installed.

### Updates

An installed app replaces itself only with a file signed by one key. Its public half is `pubkey` in `crates/app/tauri.conf.json`. The signature also names the version, so an old release cannot be passed off as a new one.

1. Once, run `.github/signing/update-key.ps1`. It asks for a password, makes the key in `skutrix-books-update-key` in your user folder, writes the public half into `tauri.conf.json`, and puts the key and its password into the `release` environment.
2. Keep the key file and the password in a password manager, then delete the folder.
3. To give another repository the same key, put the file back and run the script with `-Repository`.

**If the key or its password is lost, installed apps can never be updated again**: everyone has to download the next version by hand. If the key leaks, make a new one and release a version that expects it, signed with the old key.

Where installed apps look is `RELEASES` in `crates/server/src/updates.rs`: the releases of `skutrix/books` on GitHub. An app that is already installed keeps looking there, so that name has to stay.

## Not done yet

| | Why | What it takes |
|---|---|---|
| **winget** | One command to install on Windows | A manifest in `microsoft/winget-pkgs`, after signing |
