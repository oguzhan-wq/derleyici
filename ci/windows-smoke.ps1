$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false
$bin = (Resolve-Path 'target/release/tezgah.exe').Path
$root = Join-Path $env:RUNNER_TEMP 'Tezgah smoke'
Copy-Item -Recurse ornekler $root
foreach ($fixture in @('rust-merhaba','python-merhaba','node-merhaba','ozel-derleme')) {
  $project = Join-Path $root $fixture
  $plan = & $bin plan --project $project --profile auto --json
  if ($LASTEXITCODE) { throw "Plan alınamadı: $fixture" }
  $rows = & $bin build --project $project --profile auto --trusted --json
  if ($LASTEXITCODE) { $rows | Write-Host; throw "Derlenemedi: $fixture" }
  $done = $rows[-1] | ConvertFrom-Json
  if ($done.kind -ne 'result' -or @($done.outputs).Count -eq 0) { throw "Derleme sonucu yok: $fixture" }
  foreach ($file in $done.outputs) {
    if ($file -notlike '*.exe' -or !(Test-Path -LiteralPath $file)) { throw "EXE yok: $fixture" }
    $reply = & $file
    if ($LASTEXITCODE -or $reply -notlike '*calisti.*') { throw "EXE çalışmadı: $file" }
  }
  Write-Host "$fixture (Windows) $($done.elapsed_ms) ms; çıktı çalıştırıldı."
}
$fixture = Join-Path $root 'rust-merhaba'
$restricted = Join-Path $env:RUNNER_TEMP 'tezgah-src.zip'
Compress-Archive -Path $fixture -DestinationPath $restricted
& $bin build --project $restricted --profile auto --trusted --json
if ($LASTEXITCODE) { throw 'ZIP üzerinden Cargo derlemesi başarısız.' }
