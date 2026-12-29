# Portable x64 package. Run from a Developer PowerShell with the Windows SDK.
$ErrorActionPreference = 'Stop'
Push-Location (Split-Path -Parent $PSScriptRoot)
try {
    $hostInfo = rustc -vV
    if ($LASTEXITCODE -ne 0 -or $hostInfo -notcontains 'host: x86_64-pc-windows-msvc') {
        throw 'Use the x64 MSVC Rust toolchain on Windows.'
    }
    $metadata = cargo metadata --format-version 1 --no-deps --locked | ConvertFrom-Json
    if ($LASTEXITCODE -ne 0) { throw 'Cannot read Cargo metadata.' }
    $version = ($metadata.packages | Where-Object name -eq 'audio-recorder').version
    $target = $metadata.target_directory
    cargo build --locked --release -p audio-recorder --bin audio-recorder
    if ($LASTEXITCODE -ne 0) { throw 'Windows build failed.' }

    $folder = Join-Path $target 'windows-x64\Audio Recorder'
    $licenses = Join-Path $folder 'Licenses'
    New-Item -ItemType Directory -Force -Path $licenses | Out-Null
    $exe = Join-Path $folder 'Audio Recorder.exe'
    Copy-Item -LiteralPath (Join-Path $target 'release\audio-recorder.exe') -Destination $exe
    Copy-Item -Path 'NOTICE','LICENSE-APACHE','LICENSE-MIT','crates\app\assets\fonts\*.txt','crates\app\assets\icons\LICENSE-Lucide.txt' -Destination $licenses
    $zip = Join-Path $target "audio-recorder-$version-windows-x64.zip"
    Compress-Archive -LiteralPath $exe,$licenses -DestinationPath $zip -Force
    Get-FileHash -LiteralPath $zip -Algorithm SHA256
} finally {
    Pop-Location
}
