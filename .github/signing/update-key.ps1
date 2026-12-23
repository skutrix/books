# Makes the key that signs updates, and gives it to GitHub. Installed apps accept an update only when it is signed with this key.
#   ./update-key.ps1                      the first time: makes the key, and puts its public half into tauri.conf.json
#   ./update-key.ps1 -Repository <name>   later: gives the same key to another repository
# It asks for the password. Keep the key file and the password in your password manager: without them installed apps can never be updated again.
param([string] $Folder = "$HOME\skutrix-books-update-key", [string] $Repository = 'skutrix/books')
$ErrorActionPreference = 'Stop'
if ($PSVersionTable.PSVersion -lt [version]'7.4') { throw 'This needs PowerShell 7.4 or later.' }

$root = (Resolve-Path "$PSScriptRoot/../..").Path
$key = Join-Path $Folder 'skutrix-books-update.key'
$new = -not (Test-Path $key)
$password = Read-Host -MaskInput ($new ? 'Choose a password for the new key (12 characters or more)' : 'Password of the key')
if ($new) {
    if ($password.Length -lt 12) { throw 'Use 12 characters or more. Nothing was made.' }
    if ((Read-Host -MaskInput 'The same password again') -cne $password) { throw 'The passwords differ. Nothing was made.' }
}

function Invoke-Signer([string[]] $Arguments) {
    Push-Location $root
    try { & node node_modules/@tauri-apps/cli/tauri.js signer @Arguments | Out-Null; if ($LASTEXITCODE) { throw 'The key could not be made or used. Is the password right?' } }
    finally { Pop-Location }
}
if ($new) {
    New-Item -ItemType Directory -Force $Folder | Out-Null
    Invoke-Signer @('generate', '--ci', '--password', $password, '--write-keys', $key)
}

# Signs something, so that a wrong password is found now and not in the middle of a release.
$try = Join-Path ([IO.Path]::GetTempPath()) 'skutrix-books-key-test.txt'
Set-Content $try 'test'
$env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD = $password
try { Invoke-Signer @('sign', '--private-key-path', $key, $try) }
finally { $env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD = $null; Remove-Item $try, "$try.sig" -ErrorAction SilentlyContinue }

$public = (Get-Content "$key.pub" -Raw).Trim()
$settings = Join-Path $root 'crates/app/tauri.conf.json'
$text = Get-Content $settings -Raw
if (-not $text.Contains($public)) {
    if (-not $new) { throw 'The app expects updates signed with another key. Changing it here would cut off everyone who has the app installed.' }
    Set-Content $settings ($text -replace '("pubkey": ")[^"]*(")', "`${1}$public`${2}") -NoNewline
}

foreach ($secret in @{ TAURI_SIGNING_PRIVATE_KEY = (Get-Content $key -Raw).Trim(); TAURI_SIGNING_PRIVATE_KEY_PASSWORD = $password }.GetEnumerator()) {
    $secret.Value | gh secret set $secret.Key --env release --repo $Repository
    if ($LASTEXITCODE) { throw "GitHub did not accept $($secret.Key)." }
}
"GitHub can now sign updates in $Repository."
"Put $key and its password in your password manager now. If either is lost, installed apps can no longer be updated."
