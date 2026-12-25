#Requires -Version 7.2

param(
    [Parameter(Mandatory)][ValidateSet('Inputs', 'Sign', 'Verify')][string]$Stage,
    [Parameter(Mandatory)][string]$Target,
    [Parameter(Mandatory)][string]$BinaryPath,
    [string]$JsignPath
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

function Stop-Gate([string]$Reason) {
    # Never include tool output or exception text: it can contain signing secrets.
    Write-Host "::error::Windows target=$Target stage=$Stage file=$BinaryPath reason=$Reason"
    exit 1
}

function Get-ApprovedThumbprint {
    if ([string]::IsNullOrWhiteSpace($env:SM_CODE_SIGNING_CERT_SHA1_HASH)) {
        Stop-Gate 'Approved code-signing certificate thumbprint is missing or blank.'
    }
    $thumbprint = $env:SM_CODE_SIGNING_CERT_SHA1_HASH.Trim()
    if ($thumbprint -notmatch '^[0-9a-fA-F]{40}$') {
        Stop-Gate 'Approved code-signing certificate thumbprint is malformed.'
    }
    return $thumbprint.ToUpperInvariant()
}

function Get-PublisherAttributes($SubjectName) {
    # Read X.500 attributes from ASN.1. Text decoding can contain quoted newlines
    # that look like CN/O fields even when those attributes are absent.
    $reader = [System.Formats.Asn1.AsnReader]::new(
        [System.ReadOnlyMemory[byte]]::new($SubjectName.RawData),
        [System.Formats.Asn1.AsnEncodingRules]::DER)
    $name = $reader.ReadSequence()
    $reader.ThrowIfNotEmpty()
    $cn = [System.Collections.Generic.List[string]]::new()
    $organization = [System.Collections.Generic.List[string]]::new()
    while ($name.HasData) {
        $rdn = $name.ReadSetOf()
        while ($rdn.HasData) {
            $attribute = $rdn.ReadSequence()
            $oid = $attribute.ReadObjectIdentifier()
            if ($oid -in @('2.5.4.3', '2.5.4.10')) {
                $tag = $attribute.PeekTag()
                if ($tag.TagClass -ne [System.Formats.Asn1.TagClass]::Universal -or $tag.IsConstructed) {
                    Stop-Gate 'Signer publisher attribute encoding is invalid.'
                }
                $value = $attribute.ReadCharacterString(
                    [System.Formats.Asn1.UniversalTagNumber]$tag.TagValue)
                if ($oid -eq '2.5.4.3') { $cn.Add($value) } else { $organization.Add($value) }
            } else {
                $null = $attribute.ReadEncodedValue()
            }
            $attribute.ThrowIfNotEmpty()
        }
    }
    return @{ CN = $cn; Organization = $organization }
}

try {
    if ($Stage -in @('Inputs', 'Sign')) {
        if ([string]::IsNullOrWhiteSpace($env:SM_API_KEY)) {
            Stop-Gate 'DigiCert API key is missing or blank.'
        }
        if ([string]::IsNullOrWhiteSpace($env:SM_CLIENT_CERT_PASSWORD)) {
            Stop-Gate 'DigiCert client certificate password is missing or blank.'
        }
        if ([string]::IsNullOrWhiteSpace($env:SM_CERTIFICATE_ID)) {
            Stop-Gate 'DigiCert certificate ID is missing or blank.'
        }
    }
    if ($Stage -eq 'Inputs') {
        if ([string]::IsNullOrWhiteSpace($env:SM_CLIENT_CERT_FILE_B64)) {
            Stop-Gate 'DigiCert client certificate data is missing or blank.'
        }
        try {
            $certificateBytes = [Convert]::FromBase64String($env:SM_CLIENT_CERT_FILE_B64)
        } catch {
            Stop-Gate 'DigiCert client certificate data is not valid Base64.'
        }
        if ($certificateBytes.Length -eq 0) {
            Stop-Gate 'DigiCert client certificate data is empty.'
        }
    }
    $approved = $null
    if ($Stage -in @('Inputs', 'Verify')) {
        $approved = Get-ApprovedThumbprint
    }
    if ($Stage -eq 'Inputs') {
        Write-Host "Windows target=$Target stage=$Stage file=$BinaryPath signing inputs accepted."
        exit 0
    }
    if (-not (Test-Path -LiteralPath $BinaryPath -PathType Leaf)) {
        Stop-Gate 'Windows executable is missing.'
    }
    if ($Stage -eq 'Sign') {
        if ([string]::IsNullOrWhiteSpace($env:SM_CLIENT_CERT_FILE) -or
            -not (Test-Path -LiteralPath $env:SM_CLIENT_CERT_FILE -PathType Leaf)) {
            Stop-Gate 'DigiCert client certificate file is missing.'
        }
        if ([string]::IsNullOrWhiteSpace($JsignPath) -or
            -not (Test-Path -LiteralPath $JsignPath -PathType Leaf)) {
            Stop-Gate 'Signing tool is missing.'
        }
        $storepass = "$env:SM_API_KEY|$env:SM_CLIENT_CERT_FILE|$env:SM_CLIENT_CERT_PASSWORD"
        # Capture both streams so jsign cannot print credentials into Actions logs.
        $toolOutput = & java -jar $JsignPath --storetype DIGICERTONE `
            --storepass $storepass --alias $env:SM_CERTIFICATE_ID `
            --tsaurl 'http://timestamp.digicert.com' $BinaryPath 2>&1
        $signingExitCode = $LASTEXITCODE
        if ($signingExitCode -ne 0) {
            Stop-Gate "Signing tool failed with exit code $signingExitCode."
        }
        Write-Host "Windows target=$Target stage=$Stage file=$BinaryPath signing completed."
        exit 0
    }

    # Load explicitly because Authenticode's Windows provider does not guarantee
    # that it has loaded System.Formats.Asn1 before publisher parsing starts.
    Add-Type -AssemblyName System.Formats.Asn1 -ErrorAction Stop
    $signature = Get-AuthenticodeSignature -LiteralPath $BinaryPath -ErrorAction Stop
    if ($null -eq $signature -or [string]$signature.Status -cne 'Valid') {
        Stop-Gate 'Authenticode status is missing or not Valid.'
    }
    $certificate = $signature.SignerCertificate
    if ($null -eq $certificate) {
        Stop-Gate 'Signer certificate is missing.'
    }
    $attributes = Get-PublisherAttributes $certificate.SubjectName
    $cn = $attributes.CN
    $organization = $attributes.Organization
    $publisher = 'OKX Global Holding Company Limited'
    if ($cn.Count -ne 1 -or $organization.Count -ne 1 -or
        $cn[0] -cne $publisher -or $organization[0] -cne $publisher) {
        Stop-Gate 'Signer CN or O does not exactly match the approved OKX publisher.'
    }
    $thumbprint = [string]$certificate.Thumbprint
    if ($thumbprint -notmatch '^[0-9a-fA-F]{40}$' -or
        -not [string]::Equals($approved, $thumbprint, [StringComparison]::OrdinalIgnoreCase)) {
        Stop-Gate 'Signer certificate thumbprint does not match the approved code-signing certificate.'
    }
    Write-Host "Windows target=$Target stage=$Stage file=$BinaryPath Authenticode publisher and thumbprint verified."
} catch {
    Stop-Gate 'Signing or verification could not complete; tool or certificate processing error.'
}
