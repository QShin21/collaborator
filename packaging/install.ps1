# Latest release: irm <url> | iex
# Specific release: & ([scriptblock]::Create((irm <url>))) -Version 0.5.0
# From disk: powershell -File install.ps1 [-Version 0.5.0]
# Offline: powershell -File install.ps1 -Package <zip> [-Sha256 <hash>]
# A checksum given with -Sha256 is the one the package has to match, downloaded or not.
param(
    [string]$Version,
    [string]$Package,
    [string]$Sha256
)

# Invoke-Expression runs in the caller's scope. Only the invocation outside this
# child scope knows whether the script has a file to exit from. Every command has
# a type, so asking for it is safe in a strict session; not every command has a path.
& {
    param($FromPipeline, $Options)
    # The caller's session may be strict, and parameters that were not passed are read below.
    Set-StrictMode -Off
    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue'
    $exitCode = 1
    $failure = $null
    $work = $null
    $oldEncoding = $null
    $oldProtocol = $null
    try {
        try {
            $oldEncoding = [Console]::OutputEncoding
            [Console]::OutputEncoding = New-Object System.Text.UTF8Encoding($false)
        } catch {
            # A host without a console (the ISE before its first native command) has nothing to set.
            $oldEncoding = $null
        }
        $name = 'collaborator-windows-x64.zip'
        $temp = Join-Path $env:TEMP ([Guid]::NewGuid().ToString('N'))
        $work = (New-Item -ItemType Directory -Path $temp).FullName
        $zip = Join-Path $work $name
        $verify = $Options.ContainsKey('Sha256')
        if ($Options.ContainsKey('Package')) {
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
            try {
                $oldProtocol = [Net.ServicePointManager]::SecurityProtocol
                [Net.ServicePointManager]::SecurityProtocol = $oldProtocol -bor [Net.SecurityProtocolType]::Tls12
                Invoke-WebRequest -Uri $url -UseBasicParsing -OutFile $zip
                if (!$verify) {
                    Invoke-WebRequest -Uri "$url.sha256" -UseBasicParsing -OutFile "$zip.sha256"
                    $Sha256 = ((Get-Content -LiteralPath "$zip.sha256" -Raw).Trim() -split '\s+')[0]
                    $verify = $true
                }
            } catch {
                # Download failed.
                throw ([regex]::Unescape('\u4e0b\u8f7d\u5931\u8d25\uff1a') + $_.Exception.Message)
            } finally {
                if ($null -ne $oldProtocol) {
                    [Net.ServicePointManager]::SecurityProtocol = $oldProtocol
                }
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
    } catch {
        $failure = $_.Exception.Message
    } finally {
        try {
            if ($work) {
                Remove-Item -LiteralPath $work -Recurse -Force
            }
        } catch {
            if (!$failure) { $failure = $_.Exception.Message }
            $exitCode = 1
        }
        if ($failure) {
            Write-Host (($failure -split '\r?\n')[0]) -ForegroundColor Red
        }
        try {
            if ($null -ne $oldEncoding) {
                [Console]::OutputEncoding = $oldEncoding
            }
        } catch {
            if (!$failure) { Write-Host (($_.Exception.Message -split '\r?\n')[0]) -ForegroundColor Red }
            $exitCode = 1
        }
    }
    if ($FromPipeline) {
        $global:LASTEXITCODE = $exitCode
    } else {
        exit $exitCode
    }
} ($MyInvocation.MyCommand.CommandType -ne 'ExternalScript') $PSBoundParameters
