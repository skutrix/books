# Gives GitHub what it needs to sign and notarize the Mac app. Run it twice, as docs/maintainers/releasing.md says:
#   ./apple-setup.ps1                     makes a private key and the request file for Apple
#   ./apple-setup.ps1 -Issuer <issuer>    sends the certificate and the notarization key to the `release` environment
# Nothing secret is printed. The private key stays in this folder, readable by your Windows account only.
param([string] $Issuer, [string] $Folder = "$HOME\skutrix-apple-signing", [string] $Repository = 'skutrix/books')
$ErrorActionPreference = 'Stop'
if (-not $IsWindows -or $PSVersionTable.PSVersion -lt [version]'7.4') { throw 'This needs PowerShell 7.4 or later on Windows.' }

$keyFile = "$Folder\private-key.dpapi"
$request = "$Folder\skutrix-books.certSigningRequest"
$rsa = [Security.Cryptography.RSA]::Create(2048)

if (-not $Issuer) {
    if (Test-Path $keyFile) { throw "$keyFile exists already. Use it, or delete the folder to start again." }
    New-Item -ItemType Directory -Force $Folder | Out-Null
    ConvertTo-SecureString $rsa.ExportPkcs8PrivateKeyPem() -AsPlainText -Force | ConvertFrom-SecureString | Set-Content $keyFile
    $asked = [Security.Cryptography.X509Certificates.CertificateRequest]::new('CN=Skutrix Inc', $rsa, 'SHA256', [Security.Cryptography.RSASignaturePadding]::Pkcs1)
    Set-Content $request $asked.CreateSigningRequestPem()
    "Request for Apple: $request"
    'Save the certificate (.cer) and the notarization key (AuthKey_....p8) in the same folder, then run this again with -Issuer.'
    return
}

function Get-Only([string] $filter) {
    $found = @(Get-ChildItem $Folder -Filter $filter)
    if ($found.Count -ne 1) { throw "Expected one $filter in $Folder, found $($found.Count)." }
    $found[0]
}
if ($Issuer -notmatch '^[0-9a-fA-F-]{36}$') { throw 'The issuer ID looks like 00000000-0000-0000-0000-000000000000.' }
$api = Get-Only 'AuthKey_*.p8'
$certificate = [Security.Cryptography.X509Certificates.X509Certificate2]::new((Get-Only '*.cer').FullName)
$identity = $certificate.GetNameInfo('SimpleName', $false)
if ($identity -notmatch '^Developer ID Application: Skutrix Inc \([A-Z0-9]{10}\)$') { throw "This certificate is for `"$identity`". A `"Developer ID Application`" certificate of Skutrix Inc is needed." }
$rsa.ImportFromPem((ConvertFrom-SecureString (Get-Content $keyFile | ConvertTo-SecureString) -AsPlainText))
# Fails if the certificate was made from another request.
$pair = [Security.Cryptography.X509Certificates.RSACertificateExtensions]::CopyWithPrivateKey($certificate, $rsa)
$password = [Convert]::ToHexString([Security.Cryptography.RandomNumberGenerator]::GetBytes(24))
# macOS does not read the newer encryption that .NET may choose by itself.
$pfx = $pair.PSObject.Methods['ExportPkcs12'] ? $pair.ExportPkcs12('Pkcs12TripleDesSha1', $password) : $pair.Export('Pfx', $password)

function Send([string] $name, [string] $value) {
    $value | gh secret set $name --env release --repo $Repository
    if ($LASTEXITCODE) { throw "GitHub did not accept $name." }
}
Send APPLE_CERTIFICATE ([Convert]::ToBase64String($pfx))
Send APPLE_CERTIFICATE_PASSWORD $password
Send APPLE_API_PRIVATE_KEY (Get-Content $api -Raw)
Send APPLE_API_KEY ($api.BaseName -replace '^AuthKey_')
Send APPLE_API_ISSUER $Issuer
Send APPLE_SIGNING_IDENTITY $identity
"GitHub can now sign as $identity until $($certificate.NotAfter.ToString('yyyy-MM-dd'))."
"Keep $($api.Name) in your password manager, then delete $Folder."
