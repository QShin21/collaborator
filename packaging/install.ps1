param(
    [string]$Version,
    [string]$Package,
    [string]$Sha256
)
$ErrorActionPreference = 'Stop'

$oldEncoding = [Console]::OutputEncoding
$oldProtocol = [Net.ServicePointManager]::SecurityProtocol
$work = Join-Path $env:TEMP ([Guid]::NewGuid().ToString('N'))
$name = 'collaborator-windows-x64.zip'
$zip = Join-Path $work $name
$exitCode = 1
try {
    [Console]::OutputEncoding = New-Object System.Text.UTF8Encoding($false)
    New-Item -ItemType Directory -Path $work | Out-Null
    $verify = $PSBoundParameters.ContainsKey('Sha256')
    if ($PSBoundParameters.ContainsKey('Package')) {
        if (!$Package -or !(Test-Path -LiteralPath $Package -PathType Leaf)) {
            # Package not found.
            throw ([regex]::Unescape('\u6ca1\u6709\u627e\u5230\u5b89\u88c5\u5305\uff1a') + $Package)
        }
        Copy-Item -LiteralPath $Package -Destination $zip
    } else {
        $root = 'https://github.com/QShin21/collaborator/releases'
        $url = "$root/latest/download/$name"
        if ($Version) {
            $url = "$root/download/v$Version/$name"
        }
        # Downloading Collaborator.
        Write-Host ([regex]::Unescape('\u6b63\u5728\u4e0b\u8f7d Collaborator\u2026'))
        [Net.ServicePointManager]::SecurityProtocol = $oldProtocol -bor [Net.SecurityProtocolType]::Tls12
        try {
            Invoke-WebRequest -Uri $url -UseBasicParsing -OutFile $zip
            Invoke-WebRequest -Uri "$url.sha256" -UseBasicParsing -OutFile "$zip.sha256"
            $Sha256 = ((Get-Content -LiteralPath "$zip.sha256" -Raw).Trim() -split '\s+')[0]
            $verify = $true
        } catch {
            # Download failed.
            throw ([regex]::Unescape('\u4e0b\u8f7d\u5931\u8d25\uff1a') + $_.Exception.Message)
        }
    }
    if ($verify) {
        # Verifying the downloaded file.
        Write-Host ([regex]::Unescape('\u6b63\u5728\u6821\u9a8c\u4e0b\u8f7d\u7684\u6587\u4ef6\u2026'))
        if ((Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash -ne $Sha256) {
            # Verification failed: the file does not match the published checksum. Installation stopped.
            throw ([regex]::Unescape('\u6821\u9a8c\u5931\u8d25\uff1a\u4e0b\u8f7d\u7684\u6587\u4ef6\u548c\u53d1\u5e03\u7684\u6821\u9a8c\u503c\u4e0d\u4e00\u81f4\uff0c\u5df2\u505c\u6b62\u5b89\u88c5\u3002'))
        }
    }
    # Extracting.
    Write-Host ([regex]::Unescape('\u6b63\u5728\u89e3\u538b\u2026'))
    $destination = Join-Path $work 'package'
    Expand-Archive -LiteralPath $zip -DestinationPath $destination
    & (Join-Path $destination 'collaborator.exe') install
    $exitCode = $LASTEXITCODE
} finally {
    [Console]::OutputEncoding = $oldEncoding
    [Net.ServicePointManager]::SecurityProtocol = $oldProtocol
    Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
}
exit $exitCode
