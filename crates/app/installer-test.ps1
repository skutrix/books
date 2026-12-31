# Makes the Windows installer around a stand-in for the app, then installs, updates and uninstalls with it.
# It installs and deletes for real, in the folders the app itself uses, so it only runs on GitHub's computers.
$ErrorActionPreference = 'Stop'
if (-not $env:GITHUB_ACTIONS) { throw 'This would replace the Skutrix Books installed on this computer. It runs only on GitHub.' }
Set-Location "$PSScriptRoot/../.."

$app = "$env:LOCALAPPDATA/Skutrix Books"
$roaming = "$env:APPDATA/com.skutrix.books"
$local = "$env:LOCALAPPDATA/com.skutrix.books"
$key = 'HKCU:/Software/Microsoft/Windows/CurrentVersion/Uninstall/Skutrix Books'
$work = New-Item -ItemType Directory "$env:RUNNER_TEMP/installers"

function Check($what, $holds) {
    if (-not $holds) { throw "Not so: $what" }
    "ok: $what"
}

function Wait-Until($what, $condition) {
    foreach ($i in 1..60) {
        if (& $condition) { return "ok: $what" }
        Start-Sleep -Milliseconds 500
    }
    throw "Not so after 30 seconds: $what"
}

function New-Installer($version, $hooks) {
    $config = @{ version = $version }
    if (-not $hooks) { $config.bundle = @{ windows = @{ nsis = @{ installerHooks = $null } } } }
    $config | ConvertTo-Json -Depth 6 | Set-Content "$work/config.json"
    pnpm tauri bundle --bundles nsis --config "$work/config.json" | Out-Host
    if ($LASTEXITCODE) { throw "The installer for $version could not be made" }
    Move-Item "target/release/bundle/nsis/*_${version}_*-setup.exe" "$work/$version.exe"
    "$work/$version.exe"
}

function Install-Silently($installer) {
    $done = Start-Process $installer '/S' -Wait -PassThru
    Check "$(Split-Path -Leaf $installer) installs" ($done.ExitCode -eq 0)
}

# Uninstalls with "Delete the application data" ticked. The uninstaller goes on in a copy of itself, so its end is waited for.
function Uninstall-WithData {
    Start-Process "$app/uninstall.exe" '/S', '/DELETEAPPDATA' -Wait
    Wait-Until 'the app is uninstalled' { -not (Test-Path $key) -and -not (Test-Path "$app/uninstall.exe") }
    # Deleting the data comes after both of those.
    Start-Sleep 3
}

New-Item -ItemType Directory -Force target/release | Out-Null
Copy-Item "$env:SystemRoot/System32/where.exe" target/release/skutrix-books-app.exe
New-Item -ItemType File -Force crates/app/LICENSES.zip | Out-Null
$old = New-Installer '0.0.1' $false
$new = New-Installer '0.0.2' $true

'--- An update asks nothing and installs over the old version'
Install-Silently $old
Add-Type -Namespace Win -Name Api -MemberDefinition '[DllImport("user32.dll")] public static extern bool PostMessage(IntPtr window, uint message, IntPtr w, IntPtr l);'
$setup = Start-Process $new -PassThru
Wait-Until 'the installer opens' { $setup.Refresh(); $setup.MainWindowHandle -ne 0 }
Start-Sleep 2
# Next, once. 0x111 is WM_COMMAND, and 1 is the Next button.
[Win.Api]::PostMessage($setup.MainWindowHandle, 0x111, 1, 0) | Out-Null
Wait-Until 'one press of Next installs the new version' { (Get-ItemProperty $key).DisplayVersion -eq '0.0.2' }
Start-Sleep 2
Stop-Process $setup

foreach ($books in "$roaming/books.db", "$roaming/Acme Inc/books.db", "$roaming/books-before-update.db", "$local/Acme Inc/books.db") {
    "--- Uninstalling keeps $books"
    Install-Silently $new
    New-Item -ItemType File -Force $books, "$roaming/settings.json" | Out-Null
    Uninstall-WithData
    Check 'the books are kept' (Test-Path $books)
    Check 'the settings are kept' (Test-Path "$roaming/settings.json")
    Remove-Item -Recurse $roaming
    if (Test-Path $local) { Remove-Item -Recurse $local }
}

'--- Without books, the application data is deleted when asked'
Install-Silently $new
New-Item -ItemType File -Force "$roaming/settings.json", "$local/cache.txt" | Out-Null
Uninstall-WithData
Check 'the application data is deleted' (-not (Test-Path $roaming) -and -not (Test-Path $local))
