# Signs one file as Skutrix Inc with Azure Artifact Signing. The bundler calls it for each program file, then for the installer.
# Needs `dotnet restore` of SigningTools.csproj, an Azure sign-in that may use the certificate profile, and the three ARTIFACT_SIGNING_* variables.
param([Parameter(Mandatory)] [string] $File)
$ErrorActionPreference = 'Stop'

[xml] $project = Get-Content "$PSScriptRoot/SigningTools.csproj"
$packages = $env:NUGET_PACKAGES ? $env:NUGET_PACKAGES : (Join-Path $HOME '.nuget/packages')
function Find-Tool([string] $package, [string] $name) {
    $version = ($project.Project.ItemGroup.PackageDownload | Where-Object Include -eq $package).Version.Trim('[', ']')
    $found = Get-ChildItem (Join-Path $packages "$($package.ToLower())/$version") -Recurse -Filter $name | Where-Object FullName -match '\\x64\\' | Select-Object -First 1
    if (-not $found) { throw "$name is missing. Run: dotnet restore .github/signing/SigningTools.csproj" }
    $found.FullName
}
$signtool = Find-Tool 'Microsoft.Windows.SDK.BuildTools' 'signtool.exe'
$dlib = Find-Tool 'Microsoft.ArtifactSigning.Client' 'Azure.CodeSigning.Dlib.dll'

foreach ($name in 'ENDPOINT', 'ACCOUNT', 'PROFILE') {
    if (-not [Environment]::GetEnvironmentVariable("ARTIFACT_SIGNING_$name")) { throw "ARTIFACT_SIGNING_$name is not set. See docs/maintainers/releasing.md." }
}
$metadata = Join-Path ([IO.Path]::GetTempPath()) 'artifact-signing.json'
@{
    Endpoint               = $env:ARTIFACT_SIGNING_ENDPOINT
    CodeSigningAccountName = $env:ARTIFACT_SIGNING_ACCOUNT
    CertificateProfileName = $env:ARTIFACT_SIGNING_PROFILE
    # Leaves the Azure CLI, which is what the workflow signs in with.
    ExcludeCredentials     = @('EnvironmentCredential', 'WorkloadIdentityCredential', 'ManagedIdentityCredential', 'SharedTokenCacheCredential',
        'VisualStudioCredential', 'VisualStudioCodeCredential', 'AzurePowerShellCredential', 'AzureDeveloperCliCredential', 'InteractiveBrowserCredential')
} | ConvertTo-Json | Set-Content $metadata

# The certificates live three days. Only the timestamp keeps the signature valid after that.
& $signtool sign /v /fd SHA256 /tr http://timestamp.acs.microsoft.com /td SHA256 /d 'Skutrix Books' /dlib $dlib /dmdf $metadata $File
if ($LASTEXITCODE) { throw "signtool could not sign $File ($LASTEXITCODE)" }
