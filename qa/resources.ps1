param([int]$Target)
$p = Get-Process -Id $Target
$private = (Get-CimInstance Win32_PerfFormattedData_PerfProc_Process -Filter "IDProcess=$Target").WorkingSetPrivate
$gpu = Get-CimInstance Win32_PerfFormattedData_GPUPerformanceCounters_GPUProcessMemory -Filter "Name like 'pid_$($Target)_%'" -ErrorAction SilentlyContinue
function Get-VideoMemory([string]$field) {
    if($gpu) { return [math]::Round(($gpu | Measure-Object -Property $field -Sum).Sum/1MB,3) }
    return $null
}
$p.Refresh()
[ordered]@{
 WS=[math]::Round($p.WorkingSet64/1MB,2)
 PrivateWS=[math]::Round($private/1MB,2)
 PrivateBytes=[math]::Round($p.PrivateMemorySize64/1MB,2)
 PeakWS=[math]::Round($p.PeakWorkingSet64/1MB,2)
 threads=$p.Threads.Count
 handles=$p.HandleCount
 modules=$p.Modules.Count
 GPUshared=Get-VideoMemory SharedUsage
 GPUdedicated=Get-VideoMemory DedicatedUsage
 cpu_s=$p.TotalProcessorTime.TotalSeconds
} | ConvertTo-Json -Compress
