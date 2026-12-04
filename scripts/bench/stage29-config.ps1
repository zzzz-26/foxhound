# Preserve every effective launcher switch, including local SDK and profile
# paths. Place the generated configs and their traces in a local directory.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$BaselineLog,
    [Parameter(Mandatory)][string]$OutputDirectory
)
$ErrorActionPreference = 'Stop'
$header = Get-Content -LiteralPath $BaselineLog -TotalCount 1
$start = $header.IndexOf('switches: ', [StringComparison]::Ordinal)
if ($start -lt 0) { throw 'The first line must be a Foxhound launcher header with effective switches.' }
$fields = [regex]::Matches($header.Substring($start + 10), '(?:^| )(VICTORY_[A-Z0-9_]+)=(.*?)(?= VICTORY_[A-Z0-9_]+=|$)')
$baseline = [ordered]@{}
foreach ($field in $fields) {
    $key = $field.Groups[1].Value
    if ($baseline.Contains($key)) { throw "Repeated switch in the baseline header: $key" }
    $baseline.Add($key, $field.Groups[2].Value)
}
foreach ($key in 'VICTORY_DLSS','VICTORY_DLSS_MODE','VICTORY_TIMELINE','VICTORY_TIMELINE_AT','VICTORY_TIMELINE_FRAMES') {
    if (!$baseline.Contains($key)) { throw "Missing baseline switch: $key" }
}
if ($baseline['VICTORY_GPU_TIMING'] -eq '1') { throw 'This baseline uses split submission timing. Use the batched Stage 28 reference.' }
$folder = [IO.Directory]::CreateDirectory($OutputDirectory).FullName
$trials = [ordered]@{ 'A1-control' = '0'; 'B1-cost' = '1'; 'B2-cost' = '1'; 'A2-control' = '0' }
foreach ($trial in $trials.GetEnumerator()) {
    $config = [ordered]@{}
    foreach ($pair in $baseline.GetEnumerator()) { $config.Add($pair.Key, $pair.Value) }
    $config['VICTORY_STAGE29_GPU_COST'] = $trial.Value
    $config['VICTORY_TIMELINE'] = Join-Path $folder ($trial.Key + '.json')
    # Keep benchmark inputs separate from the .txt summary beside each trace.
    $file = Join-Path $folder ($trial.Key + '.config.txt')
    $lines = @($config.GetEnumerator() | ForEach-Object { $_.Key + '=' + $_.Value })
    [IO.File]::WriteAllLines($file, [string[]]$lines, (New-Object Text.UTF8Encoding($false)))
}
Write-Output "Prepared $($trials.Count) complete configs from $($baseline.Count) effective switches in $folder."
