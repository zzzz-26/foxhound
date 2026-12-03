# Prepare config files from a recorded baseline, or validate and archive one
# manually driven trial. Keep all trials on the same packaged executable.
[CmdletBinding(DefaultParameterSetName = 'Prepare')]
param(
    [Parameter(Mandatory)][string]$Session,
    [Parameter(Mandatory, ParameterSetName = 'Prepare')][string]$BaselineLog,
    [Parameter(ParameterSetName = 'Prepare')][switch]$NativeFromProfiledRun,
    [Parameter(Mandatory, ParameterSetName = 'Record')][ValidateSet('A','B','C','D','E','F','G','P','Q')][string]$Variant,
    [Parameter(Mandatory, ParameterSetName = 'Record')][ValidateRange(1,999)][int]$Trial,
    [Parameter(Mandatory, ParameterSetName = 'Record')][string]$Log,
    [string]$Package = (Join-Path (Split-Path (Split-Path $PSScriptRoot -Parent) -Parent) 'target\foxhound-windows-x64')
)
$ErrorActionPreference = 'Stop'
$keys = @('INDIRECT_BATCH_FLAT', 'STALE_PAGE_MERGE', 'INDIRECT_BATCH_STATS',
    'INDIRECT_STATS_SHARDED', 'GPU_PHASE_TIMING', 'PIPELINE_TIMING')
$variants = [ordered]@{
    A = '000000'
    B = '100000'
    C = '010000'
    D = '110000'
    E = '001000'
    F = '001100'
    G = '000000'
    P = '100010'
    Q = '100001'
}

function Get-Switches([string]$Path) {
    $header = Get-Content -LiteralPath $Path -TotalCount 1
    if ($header -notmatch 'switches:' -or $header -notmatch '(?:^|[ ;])console=series-x(?:[ ;]|$)') {
        throw "Expected the Series X launcher header in $Path"
    }
    $settings = [ordered]@{}
    $switches = $header.Substring($header.IndexOf('switches:') + 'switches:'.Length)
    foreach ($field in [regex]::Matches($switches, '(?:^| )VICTORY_([A-Z0-9_]+)=(.*?)(?= VICTORY_[A-Z0-9_]+=|$)')) {
        $name = $field.Groups[1].Value
        if ($name -notmatch '(_DIR|_FILE|_EXE|GAMERTAG)$') {
            $settings[$name] = $field.Groups[2].Value
        }
    }
    return $settings
}

function Get-ProfileIdentity([string[]]$Startup) {
    foreach ($line in $Startup) {
        $plain = [regex]::Replace($line, '\x1b\[[0-9;]*m', '')
        if ($plain -match 'a title profile is read path=(.+?)[ ]+groups=') {
            $path = (Resolve-Path -LiteralPath $Matches[1].Trim('"')).Path
            $table = Join-Path (Split-Path -Parent $path) 'bcpack-tables.dat'
            return [ordered]@{
                path = $path
                sha256 = (Get-FileHash -LiteralPath $path).Hash
                bcpack_sha256 = (Get-FileHash -LiteralPath $table).Hash
            }
        }
    }
    throw 'Log does not name the installed title profile.'
}

function Assert-Variant($Settings, [string]$Name) {
    for ($i = 0; $i -lt $keys.Count; $i++) {
        $want = [string]$variants[$Name][$i]
        if ($Settings[$keys[$i]] -ne $want) {
            throw "Variant $Name expects $($keys[$i])=$want, found '$($Settings[$keys[$i]])'."
        }
    }
    if ($Settings.INDIRECT_BATCH -ne '2' -or $Settings.NATIVE_1440P -ne '1' -or $Settings.DISPLAY -ne 'windowed') {
        throw 'Expected native 1440p, windowed, indirect batch mode 2.'
    }
    foreach ($key in @('DLSS', 'FSR_UPSCALE', 'FRAMEGEN', 'FSR_FRAMEGEN')) {
        if ($Settings[$key] -and $Settings[$key] -ne '0') { throw "$key must be off for this comparison." }
    }
}

$sessionPath = [IO.Path]::GetFullPath($Session)
$launcher = (Resolve-Path -LiteralPath (Join-Path $Package 'Foxhound.exe')).Path
$runtime = (Resolve-Path -LiteralPath (Join-Path $Package 'victory.exe')).Path
$runtimeHash = (Get-FileHash -LiteralPath $runtime).Hash
$launcherHash = (Get-FileHash -LiteralPath $launcher).Hash
$manifest = Join-Path $sessionPath 'manifest.json'
if ($PSCmdlet.ParameterSetName -eq 'Prepare') {
    $base = Get-Switches $BaselineLog
    $profile = $null
    $referenceName = 'A0-historical.log'
    if ($NativeFromProfiledRun) {
        $reference = Get-Content -LiteralPath $BaselineLog -TotalCount 128
        if (-not ($reference -match ('^# runtime exe_sha256=' + $runtimeHash + '\s'))) {
            throw 'The profiled reference used a different runtime.'
        }
        $profile = Get-ProfileIdentity $reference
        $referenceName = 'profiled-reference.log'
        foreach ($key in $keys + @('DLSS','FSR_UPSCALE','FSR_PATH','FRAMEGEN','FSR_FRAMEGEN',
                'GPU_TIMING','INDIRECT_CLAMP_TIMING','INDIRECT_BATCH_GPU_FAST','HASH_JOIN_HOT',
                'HASH_PLAN_CENSUS')) {
            $base[$key] = '0'
        }
        $base.NATIVE_1440P = '1'
    }
    Assert-Variant $base 'A'
    if (Test-Path -LiteralPath $sessionPath) { throw "Session already exists: $sessionPath" }
    New-Item -ItemType Directory -Path $sessionPath | Out-Null
    foreach ($name in $variants.Keys) {
        $settings = [ordered]@{}
        foreach ($item in $base.GetEnumerator()) { $settings[$item.Key] = $item.Value }
        for ($i = 0; $i -lt $keys.Count; $i++) { $settings[$keys[$i]] = [string]$variants[$name][$i] }
        $settings.GetEnumerator() | ForEach-Object { "$($_.Key)=$($_.Value)" } |
            Set-Content -LiteralPath (Join-Path $sessionPath "$name.txt") -Encoding UTF8
    }
    [ordered]@{
        baseline_sha256 = (Get-FileHash -LiteralPath $BaselineLog).Hash
        runtime_path = $runtime
        runtime_sha256 = $runtimeHash
        launcher_path = $launcher
        launcher_sha256 = $launcherHash
        launcher_version = (Get-Item -LiteralPath $launcher).VersionInfo.ProductVersion
        profile = $profile
        checkout = (& git -C $PSScriptRoot rev-parse HEAD)
        checkout_dirty = [bool](& git -C $PSScriptRoot status --porcelain)
    } | ConvertTo-Json | Set-Content -LiteralPath $manifest -Encoding UTF8
    Copy-Item -LiteralPath $BaselineLog -Destination (Join-Path $sessionPath $referenceName)
    Copy-Item -LiteralPath $PSCommandPath -Destination (Join-Path $sessionPath 'matrix-script.ps1')
    & git -C $PSScriptRoot diff --binary HEAD "--output=$(Join-Path $sessionPath 'source.diff')"
    if ($LASTEXITCODE -ne 0) { throw 'Could not archive the source diff.' }
    Write-Output "Prepared A through G and timing variants P/Q in $sessionPath. Launch $launcher and paste the chosen config into Further switches."
    return
}

$identity = Get-Content -LiteralPath $manifest -Raw | ConvertFrom-Json
if ($identity.runtime_path -ne $runtime -or $identity.launcher_path -ne $launcher -or
    $identity.runtime_sha256 -ne $runtimeHash -or $identity.launcher_sha256 -ne $launcherHash) {
    throw 'Package identity changed since the session was prepared.'
}
$settings = Get-Switches $Log
Assert-Variant $settings $Variant
$expectedSettings = Get-Content -LiteralPath (Join-Path $sessionPath "$Variant.txt")
foreach ($line in $expectedSettings) {
    $key, $value = $line -split '=', 2
    if ($settings[$key] -ne $value) { throw "Config mismatch for $key in variant $Variant." }
}
$startup = Get-Content -LiteralPath $Log -TotalCount 128
if ($startup[0] -notmatch ('^# launcher ' + [regex]::Escape($identity.launcher_version) + ';') -or
    -not ($startup -match ('^# runtime exe_sha256=' + $runtimeHash + '\s'))) {
    throw 'Log does not identify the session launcher and runtime.'
}
if ($startup[0] -notmatch '; display=windowed;' -or
    -not ($startup -match '^display\s+2560x1440 SDR, scene 2560x1440\s*$')) {
    throw 'Log does not confirm the requested display and native SDR scene.'
}
if (-not ($startup -match '^build\s+the title profile''s \([a-f0-9]{64}\)\s*$')) {
    throw 'Log does not identify a validated title profile for the title executable.'
}
if (-not ($startup -match '^frame rate: our clock 16\.667 ms; the title''s rate 60 \(')) {
    throw 'Log does not confirm that the title accepted the 60 fps patch.'
}
if ($null -ne $identity.profile) {
    $active = Get-ProfileIdentity $startup
    if ($active.path -ne $identity.profile.path -or $active.sha256 -ne $identity.profile.sha256 -or
        $active.bcpack_sha256 -ne $identity.profile.bcpack_sha256) {
        throw 'Installed title profile or table changed since the session was prepared.'
    }
}
$baseline = Join-Path $sessionPath 'A-01.log'
if (Test-Path -LiteralPath $baseline) {
    $fixed = Get-Switches $baseline
    foreach ($key in (@($settings.Keys) + @($fixed.Keys) | Sort-Object -Unique)) {
        if ($key -notin $keys -and $settings[$key] -ne $fixed[$key]) {
            throw "Uncontrolled switch change for $key compared with A-01."
        }
    }
    $title = $startup -match '^build\s'
    $firstTitle = (Get-Content -LiteralPath $baseline -TotalCount 128) -match '^build\s'
    if ($title.Count -ne 1 -or $firstTitle.Count -ne 1 -or $title[0] -ne $firstTitle[0]) {
        throw 'Title build differs from A-01.'
    }
} elseif ($Variant -ne 'A' -or $Trial -ne 1) {
    throw 'Record A-01 before recording later trials.'
}
$destination = Join-Path $sessionPath ('{0}-{1:D2}.log' -f $Variant, $Trial)
if (Test-Path -LiteralPath $destination) { throw "Trial already recorded: $destination" }
Copy-Item -LiteralPath $Log -Destination $destination
"Validated and archived $destination"
