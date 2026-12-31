# Runner probe for Windows (spec section 11.4 and delivery step 1).
#
# Turns on the Filtering Platform Connection audit subcategory, blocks a copied
# curl.exe with an outbound firewall rule, runs it against https://example.com,
# and requires a Security event 5157 (connection blocked) that names the copy.
# Removes the rule and turns the audit subcategory off again afterwards.
#
# Prints PASS or FAIL and exits 0 or 1. Needs an elevated shell (GitHub's
# Windows runners are elevated).

$ErrorActionPreference = 'Stop'
$ruleName = "ti-probe-block-curl-$PID"
$work = Join-Path $env:RUNNER_TEMP "ti-probe-$PID"
if (-not $env:RUNNER_TEMP) { $work = Join-Path $env:TEMP "ti-probe-$PID" }
$curlCopy = Join-Path $work 'ti-probe-curl.exe'
# GUID of the "Filtering Platform Connection" subcategory, stable across locales.
$subcategory = '{0CCE9226-69AE-11D9-BED3-505054503030}'
$exitCode = 1

try {
    New-Item -ItemType Directory -Force -Path $work | Out-Null
    Copy-Item "$env:SystemRoot\System32\curl.exe" $curlCopy

    auditpol /set /subcategory:"$subcategory" /success:enable /failure:enable | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "auditpol failed with $LASTEXITCODE" }

    New-NetFirewallRule -DisplayName $ruleName -Direction Outbound -Action Block `
        -Program $curlCopy -Profile Any | Out-Null

    $t0 = (Get-Date).AddSeconds(-2)
    & $curlCopy -sS -m 10 -o NUL https://example.com
    $curlExit = $LASTEXITCODE
    if ($curlExit -eq 0) { throw 'the blocked curl copy reached the network' }
    Write-Host "probe: blocked curl exited $curlExit, as expected"

    $needle = [IO.Path]::GetFileName($curlCopy)
    $hit = $null
    for ($i = 0; $i -lt 10 -and -not $hit; $i++) {
        Start-Sleep -Seconds 2
        $events = Get-WinEvent -FilterHashtable @{ LogName = 'Security'; Id = 5157; StartTime = $t0 } `
            -ErrorAction SilentlyContinue
        $hit = $events | Where-Object { $_.Message -like "*$needle*" } | Select-Object -First 1
    }
    if (-not $hit) { throw "no Security 5157 event names $needle" }
    Write-Host "probe: Security 5157 event at $($hit.TimeCreated) names $needle"
    Write-Host 'PASS: probe-windows-audit'
    $exitCode = 0
}
catch {
    Write-Host "FAIL: $_"
}
finally {
    Remove-NetFirewallRule -DisplayName $ruleName -ErrorAction SilentlyContinue
    auditpol /set /subcategory:"$subcategory" /success:disable /failure:disable | Out-Null
    Remove-Item -Recurse -Force $work -ErrorAction SilentlyContinue
}
exit $exitCode
