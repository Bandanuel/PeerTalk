# Only install to a new, unique temporary folder. No desktop or registry integration.
param([Parameter(Mandatory=$true)][string]$Distribution,[string]$Previous)
$ErrorActionPreference = "Stop"
$root = Join-Path ([IO.Path]::GetTempPath()) ("PeerTalk-setup-" + [guid]::NewGuid())
if (Test-Path -LiteralPath $root) { throw "Folder exists" }
function Invoke-PeerTalkInstaller([string]$Folder) {
    $setup = (Resolve-Path -LiteralPath (Join-Path $Folder "PeerTalk-Setup.exe")).Path
    $process = Start-Process -WindowStyle Hidden -PassThru -FilePath $setup -ArgumentList "/S /NOINTEGRATION /D=$root"
    if (!$process.WaitForExit(60000) -or $process.ExitCode) { throw "Installer failed" }
    $installed = Join-Path $root "PeerTalk.exe"
    if((Get-FileHash -LiteralPath $installed).Hash -ne (Get-FileHash -LiteralPath (Join-Path $Folder "PeerTalk.exe")).Hash) {
        throw "Installed executable differs"
    }
    Write-Output ("PASS installed " + (Get-Item -LiteralPath $installed).VersionInfo.ProductVersion)
}
if($Previous) {
    Invoke-PeerTalkInstaller $Previous
    # Simulate an in-use executable. A failed upgrade must leave the old file intact.
    $installed = Join-Path $root "PeerTalk.exe"
    $before = (Get-FileHash -LiteralPath $installed).Hash
    $lock = [IO.File]::Open($installed, "Open", "Read", "Read")
    try {
        $setup = (Resolve-Path -LiteralPath (Join-Path $Distribution "PeerTalk-Setup.exe")).Path
        $proc = Start-Process -WindowStyle Hidden -PassThru -FilePath $setup -ArgumentList "/S /NOINTEGRATION /D=$root"
        if (!$proc.WaitForExit(60000) -or !$proc.ExitCode) { throw "Expected a failed locked upgrade" }
        if ($before -ne (Get-FileHash -LiteralPath $installed).Hash) { throw "Changed locked executable" }
        Write-Output "PASS failed replacement preserved previous executable"
    } finally { $lock.Dispose() }
}
Invoke-PeerTalkInstaller $Distribution
$uninstall = Join-Path $root "Uninstall-PeerTalk.exe"
$process = Start-Process -WindowStyle Hidden -PassThru -FilePath $uninstall -ArgumentList '/S'
if (!$process.WaitForExit(60000) -or $process.ExitCode) { throw "Uninstaller failed" }
for ($i=0; $i -lt 120 -and (Test-Path -LiteralPath $root); $i++) { Start-Sleep -Milliseconds 250 }
if (Test-Path -LiteralPath $root) { throw "Unexpected uninstall result" }
Write-Output "PASS isolated uninstall"
