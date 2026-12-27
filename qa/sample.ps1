param([int]$Target)
$p=Get-Process -Id $Target
$start=$p.TotalProcessorTime.TotalSeconds
$timer=[Diagnostics.Stopwatch]::StartNew()
Start-Sleep -Seconds 4
$p.Refresh()
$sec=$timer.Elapsed.TotalSeconds
$cpu=$p.TotalProcessorTime.TotalSeconds-$start
$priv=(Get-CimInstance Win32_PerfFormattedData_PerfProc_Process -Filter "IDProcess=$($p.Id)").WorkingSetPrivate
$gpu=Get-CimInstance Win32_PerfFormattedData_GPUPerformanceCounters_GPUEngine -Filter "Name like 'pid_$($p.Id)_%'" -ErrorAction SilentlyContinue
$load=$null
if($gpu){$load=($gpu|Measure-Object -Property UtilizationPercentage -Sum).Sum}
[ordered]@{threads=$p.Threads.Count;handles=$p.HandleCount;WS=[math]::Round($p.WorkingSet64/1MB,2);PrivateBytes=[math]::Round($p.PrivateMemorySize64/1MB,2);PrivateWS=[math]::Round($priv/1MB,2);Peak=[math]::Round($p.PeakWorkingSet64/1MB,2);CPU_pct_one_core=[math]::Round(100*$cpu/$sec,2);GPU_engine_sum_pct=$load}|ConvertTo-Json -Compress