# Run from a Visual Studio Developer PowerShell with the Windows SDK and Rust installed.
param([string]$MakeNSIS = "makensis.exe")
$ErrorActionPreference = "Stop"
Set-Location -LiteralPath $PSScriptRoot
$env:CARGO_ENCODED_RUSTFLAGS = @(
    "-C", "target-feature=+crt-static",
    "--remap-path-prefix=$PSScriptRoot=PeerTalk",
    "--remap-path-prefix=$env:USERPROFILE=User"
) -join [char]31
$env:CARGO_TARGET_DIR = Join-Path $PSScriptRoot "target"
$target = "x86_64-pc-windows-msvc"
cargo build --release --locked --target $target --bin peertalk
if ($LASTEXITCODE) { throw "cargo build failed" }
Copy-Item -LiteralPath "$env:CARGO_TARGET_DIR\$target\release\peertalk.exe" -Destination "..\PeerTalk.exe" -Force
if (Get-Command $MakeNSIS -ErrorAction SilentlyContinue) {
    & $MakeNSIS /INPUTCHARSET UTF8 installer.nsi
    if ($LASTEXITCODE) { throw "NSIS build failed" }
} else {
    Write-Host "Portable EXE built. Specify -MakeNSIS for the installer."
}

