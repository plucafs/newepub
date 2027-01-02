[CmdletBinding()]
param(
    [switch]$SkipTests,
    [switch]$SkipInstaller
)

$ErrorActionPreference = "Stop"
$Root = Split-Path -Parent $PSScriptRoot
Set-Location $Root

function Invoke-Checked {
    param(
        [Parameter(Mandatory = $true)][string]$Program,
        [Parameter(ValueFromRemainingArguments = $true)][string[]]$Arguments
    )
    & $Program @Arguments
    if ($LASTEXITCODE -ne 0) {
        throw "$Program failed with exit code $LASTEXITCODE"
    }
}

$cargo = (Get-Command cargo -ErrorAction Stop).Source
$metadata = (& $cargo metadata --no-deps --format-version 1 --locked) | ConvertFrom-Json
if ($LASTEXITCODE -ne 0) {
    throw "cargo metadata failed"
}
$package = $metadata.packages | Where-Object { $_.name -eq "newepub" } | Select-Object -First 1
if (-not $package) {
    throw "newepub package not found in cargo metadata"
}
$version = $package.version
$portableBaseName = "newepub-$version-windows-x64"
$installerBaseName = "Newepub-$version-windows-x64-setup"

if (-not $SkipTests) {
    Write-Host "Running tests..."
    Invoke-Checked $cargo test --release --locked
}

Write-Host "Building Newepub $version for Windows..."
Invoke-Checked $cargo build --release --locked

$exe = Join-Path $Root "target\release\newepub.exe"
if (-not (Test-Path $exe)) {
    throw "Release executable not found: $exe"
}

$dist = Join-Path $Root "dist"
if (Test-Path $dist) {
    Remove-Item $dist -Recurse -Force
}
New-Item -ItemType Directory -Path $dist | Out-Null

$stage = Join-Path $dist $portableBaseName
New-Item -ItemType Directory -Path $stage | Out-Null
Copy-Item $exe (Join-Path $stage "newepub.exe")
Copy-Item (Join-Path $Root "README.md"), (Join-Path $Root "LICENSE") $stage
Compress-Archive -Path (Join-Path $stage "*") -DestinationPath (Join-Path $dist "$portableBaseName.zip") -CompressionLevel Optimal
Remove-Item $stage -Recurse -Force

if (-not $SkipInstaller) {
    $iscc = $null
    $isccCommand = Get-Command iscc -ErrorAction SilentlyContinue
    if ($isccCommand) {
        $iscc = $isccCommand.Source
    }
    if (-not $iscc) {
        $candidates = @(
            "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe",
            "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe"
        )
        $scoopRoot = if ($env:SCOOP) { $env:SCOOP } else { Join-Path $env:USERPROFILE "scoop" }
        $scoopInno = Join-Path $scoopRoot "apps\innosetup"
        if (Test-Path $scoopInno) {
            $candidates += Get-ChildItem $scoopInno -Filter "ISCC.exe" -Recurse -ErrorAction SilentlyContinue |
                Sort-Object FullName -Descending |
                ForEach-Object { $_.FullName }
        }
        $iscc = $candidates | Where-Object { $_ -and (Test-Path $_) } | Select-Object -First 1
    }
    if (-not $iscc) {
        throw "Inno Setup (ISCC.exe) was not found. Install Inno Setup 6 or rerun with -SkipInstaller."
    }

    $iss = Join-Path $Root "packaging\windows\newepub.iss"
    Invoke-Checked $iscc "/DAppVersion=$version" "/DOutputBaseFilename=$installerBaseName" $iss
}

$artifacts = Get-ChildItem $dist -File |
    Where-Object { $_.Name -ne "SHA256SUMS.txt" } |
    Sort-Object Name
$checksumLines = foreach ($artifact in $artifacts) {
    $hash = (Get-FileHash $artifact.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
    "$hash  $($artifact.Name)"
}
Set-Content -Path (Join-Path $dist "SHA256SUMS.txt") -Value $checksumLines -Encoding ascii

Write-Host "Release files:"
Get-ChildItem $dist -File | ForEach-Object { Write-Host "  $($_.FullName)" }
