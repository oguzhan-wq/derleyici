$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
if (!$IsWindows -or $env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted') {
  throw 'Use the hosted disposable Windows runner.'
}
$former = (Get-Item 'former/Tezgah-0.7.2-Kurulum-x64.exe').FullName
$latest = (Get-Item 'latest/Tezgah-0.7.3-Kurulum-x64.exe').FullName
$priorHash = 'e1384218c4c2d8c33286bcdb1d2cb9a02a6cf070db55186e90c67ef4a55c6fd7'
$nextHash = ((Get-Content -LiteralPath 'latest/SHA256SUMS.txt' -Raw).Trim() -split ' +')[0]
foreach ($item in @(@{Path=$former;Hash=$priorHash},@{Path=$latest;Hash=$nextHash})) {
  if ($item.Hash -notmatch '^[0-9a-fA-F]{64}$' -or (Get-FileHash -LiteralPath $item.Path).Hash -ne $item.Hash) {
    throw 'Installer digest differs.'
  }
}
$install = Join-Path $env:RUNNER_TEMP 'Tezgah Upgrade Check'
$key = 'HKCU:\Software\Tezgah'
if ((Test-Path -LiteralPath $install) -or (Test-Path -LiteralPath $key)) { throw 'Runner is not clean.' }
function Install-Checked([string]$setup, [string]$expected) {
  $proc = Start-Process -FilePath $setup -ArgumentList "/S /D=$install" -Wait -PassThru
  if ($proc.ExitCode) { throw "Installer failed: $($proc.ExitCode)" }
  $ver = & (Join-Path $install 'tezgah.exe') --version
  if ($LASTEXITCODE -or !$ver.EndsWith($expected)) { throw "Wrong version: $ver" }
}
Install-Checked $former '0.7.2'
$file = Join-Path $install 'my-own-output.txt'
Set-Content -LiteralPath $file -Value 'keep-owner-content' -NoNewline
New-ItemProperty -LiteralPath $key -Name 'UpgradeCheck' -Value 'keep-settings' -PropertyType String | Out-Null
Install-Checked $latest '0.7.3'
if ((Get-Content -LiteralPath $file -Raw) -ne 'keep-owner-content' -or
    (Get-ItemPropertyValue -LiteralPath $key -Name 'UpgradeCheck') -ne 'keep-settings') {
  throw 'Upgrade touched saved settings or user output.'
}
Write-Host 'Old settings and sample user output survived upgrade.'
$venv = Join-Path $env:RUNNER_TEMP 'upgrade-pyi'
python -m venv $venv
$py = Join-Path $venv 'Scripts\python.exe'
& $py -m pip install --only-binary=:all: -r ci/python_fixture/requirements.txt
& $py -m pip check
& $py -u ci/check_python_compression_cache.py --cli (Join-Path $install 'tezgah.exe')
& $py -u ornekler/python-masaustu/verify_package.py (Join-Path $install 'tezgah.exe') --compression standard --report tk-standard.json
& $py -u ornekler/python-masaustu/verify_package.py (Join-Path $install 'tezgah.exe') --compression fast --report tk-fast.json
& $py -u ci/capture_compression_window.py (Join-Path $install 'tezgah-masa.exe') 'tezgah-compression.bmp'
$proc = Start-Process -FilePath (Join-Path $install 'Kaldir.exe') -ArgumentList '/S' -Wait -PassThru
if ($proc.ExitCode -or (Test-Path -LiteralPath (Join-Path $install 'tezgah.exe')) -or
    (Get-Content -LiteralPath $file -Raw) -ne 'keep-owner-content' -or
    (Get-ItemPropertyValue -LiteralPath $key -Name 'UpgradeCheck') -ne 'keep-settings') {
  throw 'Uninstall result differs.'
}
Write-Host 'Upgrade and uninstall preserved user data.'
