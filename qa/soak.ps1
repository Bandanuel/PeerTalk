# Windows only. Run from the source root. Eight disposable LAN-only identities.
param([ValidateRange(24,72)][int]$Hours=24, [switch]$Smoke,
      [string]$Output = (Join-Path ([IO.Path]::GetTempPath()) ("PeerTalk-soak-"+[guid]::NewGuid())))
$ErrorActionPreference="Stop"
if (Test-Path -LiteralPath $Output) { throw "Choose a new output directory" }
New-Item -ItemType Directory -Path $Output | Out-Null
$oldSeconds=$env:PT_SOAK_SECONDS
$oldStack=$env:RUST_MIN_STACK
try {
    $env:RUST_MIN_STACK="16777216"
    $env:PT_SOAK_SECONDS=if($Smoke){"12"}else{[string]($Hours*3600)}
    $messages=cargo test --locked --release --target x86_64-pc-windows-msvc --bin peertalk --no-run --message-format=json
    if ($LASTEXITCODE) { throw "Test build failed" }
    $tests=$messages | ForEach-Object { $_ | ConvertFrom-Json } | Where-Object {
        $_.reason -eq "compiler-artifact" -and $_.profile.test -and $_.target.name -eq "peertalk" -and $_.executable
    }
    if (@($tests).Count -ne 1) { throw "Test executable not found" }
    $p=Start-Process -WindowStyle Hidden -FilePath $tests.executable -PassThru -ArgumentList "--exact mesh_tests::conference --nocapture" -RedirectStandardOutput "$Output/media.log" -RedirectStandardError "$Output/errors.log"
    $limit=[DateTime]::UtcNow.AddSeconds([int]$env:PT_SOAK_SECONDS+300)
    while (!$p.HasExited) {
        if ([DateTime]::UtcNow -gt $limit) {
            $p.Kill()
            throw "Conference exceeded the time budget"
        }
        $p.Refresh()
        $udp=@(Get-NetUDPEndpoint -OwningProcess $p.Id -ErrorAction SilentlyContinue)
        $tcp=@(Get-NetTCPConnection -OwningProcess $p.Id -ErrorAction SilentlyContinue)
        if($p.HasExited){break}
        [pscustomobject]@{
            utc=[DateTime]::UtcNow.ToString("o")
            ws=$p.WorkingSet64
            privateBytes=$p.PrivateMemorySize64
            cpuSeconds=$p.CPU
            handles=$p.HandleCount
            threads=$p.Threads.Count
            tcp=$tcp.Count
            udp=$udp.Count
        } | Export-Csv -NoTypeInformation -Append -Path "$Output/resources.csv"
        if ($p.WaitForExit(60000)) { break }
    }
    $p.WaitForExit()
    if ($p.ExitCode -or !(Select-String -Path "$Output/media.log" -SimpleMatch "1 passed")) { throw "Media failure. See $Output" }
    Write-Output "PASS $($env:PT_SOAK_SECONDS) seconds of 8-way audio. Review $Output"
} finally {
    $env:PT_SOAK_SECONDS=$oldSeconds
    $env:RUST_MIN_STACK=$oldStack
}
