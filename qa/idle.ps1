# Only the new process started with its own temporary profile is sampled.
param([Parameter(Mandatory=$true)][string]$Exe)
$ErrorActionPreference = 'Stop'
$binary = (Resolve-Path -LiteralPath $Exe).Path
$version = (Get-Item -LiteralPath $binary).VersionInfo.ProductVersion
$tempProfile = Join-Path $env:TEMP ("PeerTalk-idle-" + [guid]::NewGuid())
if (Test-Path -LiteralPath $tempProfile) { throw 'Profile already exists' }
if (-not ('PeerTalkIdle' -as [type])) {
Add-Type -TypeDefinition @"
using System;
using System.Diagnostics;
using System.Runtime.InteropServices;
public static class PeerTalkIdle {
    [StructLayout(LayoutKind.Sequential)]
    struct Page { public IntPtr address; public UIntPtr flags; }
    [DllImport("psapi.dll", SetLastError = true)]
    static extern bool QueryWorkingSetEx(IntPtr process, [In,Out] Page[] pages, int size);
    // Page flags only. No process contents are read.
    public static double[] ResidentMiB(Process process) {
        int pageSize = Environment.SystemPageSize;
        double[] sums = new double[4];
        foreach (ProcessModule m in process.Modules) {
            int bucket = m.BaseAddress == process.MainModule.BaseAddress ? 0 : 2;
            var pages = new Page[(m.ModuleMemorySize + pageSize - 1) / pageSize];
            for (int i = 0; i < pages.Length; ++i)
                pages[i].address = IntPtr.Add(m.BaseAddress, i * pageSize);
            if (!QueryWorkingSetEx(process.Handle, pages, pages.Length * Marshal.SizeOf<Page>()))
                throw new System.ComponentModel.Win32Exception(Marshal.GetLastWin32Error());
            foreach (Page p in pages) {
                var flags = p.flags.ToUInt64();
                if ((flags & 1) == 0) continue;
                sums[bucket] += pageSize / 1048576.0;
                if ((flags & 0x8000) != 0) sums[bucket+1] += pageSize / 1048576.0;
            }
        }
        return sums;
    }
}
"@
}
$startTimer = [Diagnostics.Stopwatch]::StartNew()
$client = Start-Process -FilePath $binary -WindowStyle Hidden -PassThru -ArgumentList ('--profile "'+$tempProfile+'"')
try {
    if ($client.WaitForInputIdle(10000)) { $readyMs=$startTimer.ElapsedMilliseconds }
    Start-Sleep -Seconds 12
    foreach ($mode in 'window','tray') {
        if ($mode -eq 'tray') {
            if (!$client.CloseMainWindow()) { throw 'Cannot hide window' }
            Start-Sleep -Seconds 3
        }
        $client.Refresh()
        $start=$client.TotalProcessorTime.TotalSeconds
        $timer=[Diagnostics.Stopwatch]::StartNew()
        Start-Sleep -Seconds 10
        $client.Refresh()
        $elapsed=$timer.Elapsed.TotalSeconds
        $cpu=$client.TotalProcessorTime.TotalSeconds-$start
        $priv=(Get-CimInstance Win32_PerfFormattedData_PerfProc_Process -Filter "IDProcess=$($client.Id)").WorkingSetPrivate
        $pages=[PeerTalkIdle]::ResidentMiB($client)
        [ordered]@{
            version=$version
            mode=$mode
            inputIdleMs=$readyMs
            handles=$client.HandleCount
            threads=$client.Threads.Count
            WS=[math]::Round($client.WorkingSet64/1MB,2)
            PrivateWS=[math]::Round($priv/1MB,2)
            PrivateBytes=[math]::Round($client.PrivateMemorySize64/1MB,2)
            Peak=[math]::Round($client.PeakWorkingSet64/1MB,2)
            CPU_pct_one_core=[math]::Round(100*$cpu/$elapsed,2)
            exe_image=[math]::Round($pages[0],2)
            exe_shareable=[math]::Round($pages[1],2)
            dll_image=[math]::Round($pages[2],2)
            dll_shareable=[math]::Round($pages[3],2)
        } | ConvertTo-Json -Compress
    }
} finally {
    if (!$client.HasExited -and $client.Path -eq $binary) {
        Stop-Process -InputObject $client -Force
    }
}
