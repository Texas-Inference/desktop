# Builds ti-agent, the custom goose-acp (spec section 8.2), on Windows.
# Mirrors harness/build.sh step for step.
#
# Usage: harness\build.ps1 [-Target TRIPLE] [-PrepareOnly] [-SourceOnly]
#
# Environment: TI_SKIP_PATCH, TI_SKIP_PATCH_KEEP_TESTS, TI_EXTRA_FEATURES,
# TI_GOOSE_DIR, TI_SKIP_LICENSES, TI_LOCAL_PROFILE, CARGO_TARGET_DIR, as in
# build.sh.
[CmdletBinding()]
param(
    [string]$Target = 'x86_64-pc-windows-msvc',
    [switch]$PrepareOnly,
    [switch]$SourceOnly
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

function Fail([string]$Message) {
    Write-Host "harness/build.ps1: FAIL: $Message"
    exit 1
}
function Step([string]$Message) { Write-Host "==> $Message" }
function Invoke-Checked([string]$What, [scriptblock]$Block) {
    & $Block
    if ($LASTEXITCODE -ne 0) { Fail "$What (exit code $LASTEXITCODE)" }
}

$Harness = $PSScriptRoot
$Repo = Split-Path $Harness -Parent
$Tools = Join-Path $Harness 'tools'
$Python = if ($env:PYTHON) { $env:PYTHON } else { 'python' }

foreach ($tool in @('git', $Python, 'cargo')) {
    if (-not (Get-Command $tool -ErrorAction SilentlyContinue)) { Fail "$tool is not installed" }
}
if ($Target -notlike '*-windows-msvc') { Fail "use harness/build.sh for $Target" }

$lockVars = & $Python (Join-Path $Tools 'lock.py') (Join-Path $Harness 'goose.lock') ps1
if ($LASTEXITCODE -ne 0) { Fail 'could not read harness/goose.lock' }
Invoke-Expression ($lockVars -join "`n")

$GooseDir = if ($env:TI_GOOSE_DIR) { $env:TI_GOOSE_DIR } else { Join-Path $Harness 'work\goose' }
if (-not $env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR = Join-Path $Harness 'work\target' }
$Out = Join-Path $Harness "out\$Target"
$Skip = "$env:TI_SKIP_PATCH"
if ($Skip -and $Skip -notmatch '^\d{4}$') { Fail "TI_SKIP_PATCH must be a four digit patch number, got '$Skip'" }

# 1. Fetch the pinned commit: shallow, blob-less, sparse.
Step "Goose $LOCK_COMMIT into $GooseDir"
if (-not (Test-Path (Join-Path $GooseDir '.git'))) {
    New-Item -ItemType Directory -Force $GooseDir | Out-Null
    Invoke-Checked 'git init failed' { git -C $GooseDir init -q }
    Invoke-Checked 'git remote add failed' { git -C $GooseDir remote add origin $LOCK_REPO }
}
Invoke-Checked 'git config failed' { git -C $GooseDir config core.autocrlf false }
Invoke-Checked 'git config failed' { git -C $GooseDir config core.longpaths true }
Invoke-Checked 'git sparse-checkout failed' {
    git -C $GooseDir sparse-checkout set --no-cone '/crates/' '/.cargo/' '/Cargo.toml' '/Cargo.lock' '/rust-toolchain.toml' '/LICENSE' '/NOTICE'
}
$ErrorActionPreference = 'Continue'
git -C $GooseDir cat-file -e "$LOCK_COMMIT^{commit}" 2>$null
$haveCommit = $LASTEXITCODE -eq 0
$ErrorActionPreference = 'Stop'
if (-not $haveCommit) {
    Invoke-Checked "could not fetch $LOCK_COMMIT from $LOCK_REPO" {
        git -C $GooseDir fetch -q --depth 1 --filter=blob:none origin $LOCK_COMMIT
    }
}
Invoke-Checked 'git checkout failed' { git -C $GooseDir checkout -q --force --detach $LOCK_COMMIT }
Invoke-Checked 'git clean failed' { git -C $GooseDir clean -q -fdx }
$actual = (git -C $GooseDir rev-parse HEAD).Trim()
if ($actual -ne $LOCK_COMMIT) { Fail "checked-out commit $actual is not the pinned $LOCK_COMMIT" }
Write-Host "PASS commit: $actual"
if ($SourceOnly) { Write-Host "Pinned Goose source at $GooseDir"; exit 0 }

# 2. Apply exactly the patches goose.lock lists, in its order.
foreach ($never in ($LOCK_NEVER_SKIP -split ' ' | Where-Object { $_ })) {
    if ($Skip -eq $never) { Fail "patch $never holds code other patches build on and is never skipped" }
}
$listed = @($LOCK_PATCHES -split ' ' | Where-Object { $_ })
$onDisk = @(Get-ChildItem (Join-Path $Harness 'patches') -File | ForEach-Object { $_.Name })
$listedSorted = ($listed | Sort-Object { $_ } -CaseSensitive) -join ' '
$diskSorted = ($onDisk | Sort-Object { $_ } -CaseSensitive) -join ' '
if ($listedSorted -ne $diskSorted) {
    Write-Host "harness/patches: $diskSorted"
    Write-Host "goose.lock:      $listedSorted"
    Fail 'harness/patches does not hold exactly the patches goose.lock lists'
}
$patches = @($listed | ForEach-Object { Get-Item (Join-Path (Join-Path $Harness 'patches') $_) })
$skipped = $false
foreach ($patch in $patches) {
    $number = $patch.Name.Substring(0, 4)
    if ($number -eq $Skip) {
        $skipped = $true
        if ($env:TI_SKIP_PATCH_KEEP_TESTS -eq '1') {
            $testsOnly = [System.IO.Path]::GetTempFileName()
            Invoke-Checked "patch $number has no proving-test hunks" {
                & $Python (Join-Path $Tools 'patch_tests_only.py') $number $patch.FullName $testsOnly
            }
            Invoke-Checked "the test hunks of patch $number do not apply" { git -C $GooseDir apply --check $testsOnly }
            Invoke-Checked "the test hunks of patch $number do not apply" { git -C $GooseDir apply $testsOnly }
            Remove-Item $testsOnly
            Write-Host "SKIP patch $number (its proving-test hunks applied)"
        } else {
            Write-Host "SKIP patch $number (TI_SKIP_PATCH)"
        }
        continue
    }
    Invoke-Checked "patch $($patch.Name) does not apply to $LOCK_COMMIT" { git -C $GooseDir apply --check $patch.FullName }
    Invoke-Checked "patch $($patch.Name) failed to apply" { git -C $GooseDir apply $patch.FullName }
    Write-Host "PASS patch $($patch.Name)"
}
if ($Skip -and -not $skipped) { Fail "TI_SKIP_PATCH=$Skip names no patch" }
if ($PrepareOnly) { Write-Host "Prepared patched Goose tree at $GooseDir"; exit 0 }

# 3. Build.
$profileName = if ($env:TI_LOCAL_PROFILE) { $env:TI_LOCAL_PROFILE } else { $LOCK_PROFILE }
if ($env:TI_LOCAL_PROFILE) {
    if ($env:CI) { Fail 'TI_LOCAL_PROFILE is for local proof only and must not be set in CI' }
    Write-Host "NOTE: local proof build with profile '$profileName', not the shipped '$LOCK_PROFILE'"
}
$profileEnv = $profileName.ToUpperInvariant().Replace('-', '_')
foreach ($override in ($LOCK_PROFILE_OVERRIDES -split ' ' | Where-Object { $_ })) {
    $key, $value = $override -split '=', 2
    Set-Item -Path "Env:CARGO_PROFILE_${profileEnv}_$key" -Value $value
}
$features = $LOCK_FEATURES
if ($env:TI_EXTRA_FEATURES) { $features = "$features,$env:TI_EXTRA_FEATURES" }
$cargoArgs = @('build', '--locked', '-p', $LOCK_PACKAGE, '--bin', $LOCK_BIN, '--profile', $profileName, '--features', $features, '--target', $Target)
if ($LOCK_NO_DEFAULT_FEATURES -eq '1') { $cargoArgs += '--no-default-features' }
Step "cargo $($cargoArgs -join ' ')"
$buildStart = Get-Date
Push-Location $GooseDir
try { & cargo @cargoArgs; $code = $LASTEXITCODE } finally { Pop-Location }
if ($code -ne 0) { Fail 'cargo build failed' }
$buildSeconds = [int]((Get-Date) - $buildStart).TotalSeconds
git -C $GooseDir diff --quiet -- Cargo.lock
if ($LASTEXITCODE -ne 0) { Fail "the build changed Goose's Cargo.lock" }
$binDir = Join-Path $env:CARGO_TARGET_DIR "$Target\$profileName"
$bin = Join-Path $binDir "$LOCK_BIN.exe"
if (-not (Test-Path $bin)) { Fail "built binary not found at $bin" }

# 4. Verify: version, CI-01 strings, linkage.
Step "verify $bin"
Invoke-Checked 'verify failed (CI-01)' {
    & $Python (Join-Path $Tools 'verify_binary.py') --binary $bin --target $Target `
        --version-line "goose-acp $LOCK_CRATE_VERSION" --strings (Join-Path $Harness 'verify-strings.txt')
}

if (Test-Path $Out) { Remove-Item -Recurse -Force $Out }
New-Item -ItemType Directory -Force $Out | Out-Null

# 5. Notices and cargo-deny (CI-02).
if ($env:TI_SKIP_LICENSES -eq '1') {
    if (-not ($Skip -or $env:TI_EXTRA_FEATURES)) { Fail 'TI_SKIP_LICENSES is only for break builds' }
    Write-Host 'SKIP notices and cargo-deny (break build)'
} else {
    foreach ($tool in @('cargo-about', 'cargo-deny')) {
        if (-not (Get-Command $tool -ErrorAction SilentlyContinue)) { Fail "$tool is not installed" }
    }
    Step 'cargo about generate'
    $aboutOut = [System.IO.Path]::GetTempFileName()
    Push-Location $GooseDir
    try {
        & cargo about generate --locked --manifest-path crates/goose/Cargo.toml `
            --config (Join-Path $Harness 'about.toml') --no-default-features --features ($features -replace ',', ' ') `
            --target $Target --fail (Join-Path $Harness 'about.hbs') -o $aboutOut
        $code = $LASTEXITCODE
    } finally { Pop-Location }
    if ($code -ne 0) { Fail 'cargo about failed (a license is outside the allowlist or unknown)' }
    Invoke-Checked 'could not write the notices file' {
        & $Python (Join-Path $Tools 'write_notices.py') --goose $GooseDir --commit $LOCK_COMMIT --repo $LOCK_REPO `
            --patches (Join-Path $Harness 'patches') --about $aboutOut --out (Join-Path $Out 'THIRD_PARTY_NOTICES-ti-agent.txt')
    }
    Remove-Item $aboutOut
    Step 'cargo deny check licenses advisories bans sources'
    $denyConfig = [System.IO.Path]::GetTempFileName()
    Invoke-Checked 'could not merge advisories-accepted.toml' {
        & $Python (Join-Path $Tools 'deny_config.py') (Join-Path $Repo 'deny.toml') (Join-Path $Harness 'advisories-accepted.toml') $denyConfig
    }
    Push-Location $GooseDir
    try {
        & cargo deny --manifest-path crates/goose/Cargo.toml --config $denyConfig --no-default-features `
            --features $features --target $Target --locked check --allow wildcard licenses advisories bans sources
        $code = $LASTEXITCODE
    } finally { Pop-Location }
    Remove-Item $denyConfig
    if ($code -ne 0) { Fail 'cargo deny failed (CI-02)' }
    Write-Host 'PASS CI-02: licenses, advisories, bans, and sources for the goose-acp tree'
}

# 6. Copy, keep the PDB, measure. MSVC builds keep debug info in the PDB, so
# the executable needs no stripping.
Step "copy to $Out"
$final = Join-Path $Out "ti-agent-$Target.exe"
Copy-Item $bin $final
$pdb = Join-Path $binDir ($LOCK_BIN.Replace('-', '_') + '.pdb')
if (Test-Path $pdb) { Copy-Item $pdb (Join-Path $Out "ti-agent-$Target.pdb") } else { Fail "debug file not found at $pdb" }
& $final --version | Out-Null
if ($LASTEXITCODE -ne 0) { Fail 'the copied binary does not run' }
$initJson = Join-Path $Out 'init.json'
Invoke-Checked 'ti-agent did not answer ACP initialize' { & $Python (Join-Path $Tools 'acp_init_time.py') $final --json $initJson }
$size = (Get-Item $final).Length
$key = (& $Python (Join-Path $Tools 'harness_key.py') --skip-patch "$Skip" --extra-features "$env:TI_EXTRA_FEATURES").Trim()
$initMs = (Get-Content $initJson | ConvertFrom-Json).initialize_ms
Remove-Item $initJson
$info = [ordered]@{
    target = $Target; key = $key; commit = $LOCK_COMMIT; profile = $profileName; features = $features; skip_patch = $Skip
    size_bytes = $size; initialize_ms = $initMs; build_seconds = $buildSeconds
}
$info | ConvertTo-Json -Compress | Set-Content -Encoding utf8 (Join-Path $Out 'build-info.json')
if ($env:GITHUB_STEP_SUMMARY) {
    $skipText = if ($Skip) { $Skip } else { 'none' }
    @(
        "### ti-agent $Target", '',
        '| Profile | Features | Skipped patch | Size (bytes) | ACP initialize (ms) | Build (s) |',
        '|---|---|---|---|---|---|',
        "| $profileName | $features | $skipText | $size | $initMs | $buildSeconds |"
    ) | Add-Content -Encoding utf8 $env:GITHUB_STEP_SUMMARY
}
Write-Host "PASS ti-agent ${Target}: $size bytes, initialize in $initMs ms, build $buildSeconds s"
Write-Host "Output: $Out"
