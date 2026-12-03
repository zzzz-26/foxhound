# Builds the launcher (launcher\Launcher.cs) into target\launcher\Foxhound.exe with the C# compiler of the
# .NET Framework that Windows 10 and 11 have; nothing to install.
#   .\scripts\build-launcher.ps1
#   .\scripts\build-launcher.ps1 -Package     also builds victory.exe (profile dist: one optimized unit, x86-64-v3; without this PC's paths in it)
#                                             and puts both, a README.txt and the licence into
#                                             target\foxhound-windows-x64 and its .zip
param([switch]$Package)
$ErrorActionPreference = 'Stop'
$repo = Split-Path $PSScriptRoot -Parent
$csc = Join-Path $env:WINDIR 'Microsoft.NET\Framework64\v4.0.30319\csc.exe'
if (-not (Test-Path $csc)) { throw "No $csc (the .NET Framework 4 compiler)." }
$out = Join-Path $repo 'target\launcher'
New-Item -ItemType Directory -Force $out | Out-Null
$exe = Join-Path $out 'Foxhound.exe'
& $csc -nologo -target:winexe -platform:x64 -optimize+ "-out:$exe" -r:System.dll -r:System.Drawing.dll -r:System.Windows.Forms.dll (Join-Path $repo 'launcher\Launcher.cs')
if ($LASTEXITCODE -ne 0) { throw 'the launcher did not compile' }
"built $exe"
if ($Package) {
    # The layer, built here so that no path of this PC is left in the program (the compiler writes source paths
    # into it for its error messages): into a target folder of its own, so the usual one keeps its build.
    # CARGO_ENCODED_RUSTFLAGS and not RUSTFLAGS: cargo splits RUSTFLAGS at spaces, so a user name or a checkout
    # path with a space in it reaches the compiler in pieces ("--remap-path-prefix must contain '=' between FROM
    # and TO"). The encoded form is split at U+001F instead, which no path can hold, so the paths arrive whole.
    $sep = [char]0x1f
    $env:CARGO_ENCODED_RUSTFLAGS = "--remap-path-prefix=$($env:USERPROFILE)=~${sep}--remap-path-prefix=$repo=.${sep}-C${sep}target-cpu=x86-64-v3"
    Push-Location $repo
    # (cargo writes its progress to the error stream: that must not end this script)
    $ErrorActionPreference = 'Continue'
    try { & cargo build --profile dist --locked -p victory --target-dir (Join-Path $repo 'target\dist'); $built = $LASTEXITCODE }
    finally { Pop-Location; Remove-Item Env:CARGO_ENCODED_RUSTFLAGS; $ErrorActionPreference = 'Stop' }
    if ($built -ne 0) { throw 'the layer did not build' }
    $victory = Join-Path $repo 'target\dist\dist\victory.exe'
    $dir = Join-Path $repo 'target\foxhound-windows-x64'
    $target = (Resolve-Path -LiteralPath (Join-Path $repo 'target')).Path
    $work = Join-Path $target ('package-' + [guid]::NewGuid().ToString('N'))
    $ready = Join-Path $work 'ready'
    $previous = Join-Path $work 'previous'
    $archive = Join-Path $work 'ready.zip'
    New-Item -ItemType Directory -Path $ready -Force | Out-Null
    Copy-Item $exe, $victory $ready
    Copy-Item (Join-Path $repo 'launcher\README.txt') $ready
    Copy-Item (Join-Path $repo 'LICENSE') $ready
    Copy-Item (Join-Path $repo 'THIRD_PARTY_NOTICES.md') $ready
    # Windows-10-Patch: the Agility SDK runtime beside victory.exe (see apps\victory\src\agility.rs)
    $agility = Join-Path $repo 'agility\D3D12'
    if (Test-Path $agility) { Copy-Item -Recurse $agility $ready }
    $zip = "$dir.zip"
    Compress-Archive -Path (Join-Path $ready '*') -DestinationPath $archive
    # A running launcher can prevent a directory rename. Never tear out
    # the other files in its package before discovering that.
    $movedOld = $false
    $installed = $false
    try {
        if ([IO.Directory]::Exists($dir)) {
            [IO.Directory]::Move($dir, $previous)
            $movedOld = $true
        }
        [IO.Directory]::Move($ready, $dir)
        $installed = $true
        if ([IO.File]::Exists($zip)) {
            [IO.File]::Replace($archive, $zip, (Join-Path $work 'previous.zip'))
        } else {
            [IO.File]::Move($archive, $zip)
        }
    } catch {
        if ($installed) { [IO.Directory]::Move($dir, $ready) }
        if ($movedOld) { [IO.Directory]::Move($previous, $dir) }
        throw "Could not publish the package. The prepared build is in $ready. $($_.Exception.Message)"
    }
    if ((Split-Path (Resolve-Path -LiteralPath $work).Path -Parent) -eq $target) {
        try { Remove-Item -LiteralPath $work -Recurse -Force }
        catch { Write-Warning "Package installed. Previous files still in use were retained in $work." }
    }
    Get-ChildItem $dir, $zip -File | ForEach-Object { '{0,12:N0}  {1}  {2}' -f $_.Length, (Get-FileHash $_.FullName -Algorithm SHA256).Hash, $_.Name }
}
