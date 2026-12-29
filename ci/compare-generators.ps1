$ErrorActionPreference='Stop'
$vswhere=Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
$vs= (& $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath | Select-Object -First 1)
if (!$vs) { throw 'Visual Studio installation missing.' }
$dev=Join-Path $vs 'Common7\Tools\VsDevCmd.bat'
$cmd=Join-Path $env:RUNNER_TEMP 'tezgah-vs-env.cmd'
@(
    '@echo off',
    ('call "{0}" -no_logo -arch=x64 -host_arch=x64 >nul || exit /b 1' -f $dev),
    'set'
) | Set-Content -LiteralPath $cmd -Encoding ascii
$raw=& $env:ComSpec /d /c $cmd
if ($LASTEXITCODE) { throw 'MSVC environment failed.' }
foreach ($line in $raw) {
    if ($line -match '^([A-Za-z_][A-Za-z_0-9()]*)=(.*)$') {
        [Environment]::SetEnvironmentVariable($Matches[1],$Matches[2],'Process')
    }
}
$compiler=Get-Command cl.exe -ErrorAction Stop
$ninja=Get-Command ninja.exe -ErrorAction SilentlyContinue
if (!$ninja) {
    $ninjaDirectory=Join-Path $vs 'Common7\IDE\CommonExtensions\Microsoft\CMake\Ninja'
    if (!(Test-Path -LiteralPath (Join-Path $ninjaDirectory 'ninja.exe'))) { throw 'Ninja missing.' }
    $env:PATH="$ninjaDirectory;$env:PATH"
}
$env:CC=$compiler.Source
$env:CXX=$compiler.Source
$env:TEZGAH_EXPECT_CXX=$compiler.Source
$env:PYTHONUTF8='1'
$rpt=Join-Path $PWD 'generator-times.txt'
foreach ($g in @('Visual Studio 17 2022','Ninja','Ninja','Visual Studio 17 2022')) {
    $env:CMAKE_GENERATOR=$g
    Write-Host "Generator: $g"
    "Generator: $g" | Add-Content -Encoding utf8 -LiteralPath $rpt
    python -u ci/benchmark_cmake.py --units 48 --jobs 2 |
        Tee-Object -Append -FilePath $rpt
    if ($LASTEXITCODE) { throw "Benchmark failed: $g" }
}
