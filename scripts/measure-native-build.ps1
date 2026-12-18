# Sample the compiler and linker together on the dedicated Windows runner.
# Keep Cargo's own concurrency and the build's exit code.
$ErrorActionPreference = "Stop"
$watch = [Diagnostics.Stopwatch]::StartNew()
$build = Start-Process -FilePath "bun" -ArgumentList "scripts/build-native.ts" -NoNewWindow -PassThru
$peak = 0L
try {
    do {
        $tools = Get-Process -Name cargo,rustc,link,lld-link,rust-lld,bun -ErrorAction SilentlyContinue
        $bytes = ($tools | Measure-Object -Property WorkingSet64 -Sum).Sum
        if ($bytes -gt $peak) { $peak = $bytes }
    } until ($build.WaitForExit(1000))
    $result = $build.ExitCode
} finally {
    if (!$build.HasExited) { $build.Kill($true) }
    $build.Dispose()
}
$mib = [Math]::Ceiling($peak / 1MB)
Write-Host "Windows native build took $($watch.Elapsed.TotalSeconds) seconds. Sampled peak working set $mib MiB."
if ($peak -gt 7GB) { Write-Host "::warning::Windows native build exceeded 7 GiB ($mib MiB)." }
exit $result
