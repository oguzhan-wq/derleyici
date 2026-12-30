$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false
if (!$IsWindows -or $env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted') {
    throw 'Bu deneme yalnızca geçici GitHub Windows makinesinde çalışır.'
}
$cli = (Resolve-Path 'target/release/tezgah.exe').Path
$sample = (Resolve-Path 'ornekler/android-merhaba').Path
$root = Join-Path $env:RUNNER_TEMP ('tz-jdk-' + [guid]::NewGuid().ToString('N'))
$project = Join-Path $root 'AndroidProje'
$local = Join-Path $root 'Local'
$empty = Join-Path $root 'Empty'
New-Item -ItemType Directory -Path $root,$local,$empty | Out-Null
Copy-Item -LiteralPath $sample -Destination $project -Recurse
Push-Location $project
try {
    gradle wrapper --gradle-version 8.9
    if ($LASTEXITCODE -or !(Test-Path 'gradle/wrapper/gradle-wrapper.jar')) { throw 'Gradle wrapper hazırlanamadı.' }
} finally { Pop-Location }

# Only this Actions step and its children are affected. The host JDK is not removed.
Get-ChildItem Env: | Where-Object Name -Like 'JAVA_HOME*' | ForEach-Object { Remove-Item "Env:$($_.Name)" }
foreach ($key in 'JDK_HOME','STUDIO_JDK','JRE_HOME','JAVA_TOOL_OPTIONS','JDK_JAVA_OPTIONS','_JAVA_OPTIONS','GRADLE_OPTS') {
    Remove-Item "Env:$key" -ErrorAction SilentlyContinue
}
$env:ProgramFiles = $empty
$env:ProgramW6432 = $empty
$env:USERPROFILE = $empty
$env:LOCALAPPDATA = $local
$env:PATH = Join-Path $env:SystemRoot 'System32'
$env:GRADLE_USER_HOME = Join-Path $root 'Gradle'

# Assert the environment as the native child sees it, not just PowerShell variables.
if ((& (Join-Path $env:SystemRoot 'System32/cmd.exe') /d /c 'if defined JAVA_HOME echo FOUND') -contains 'FOUND') {
    throw 'JAVA_HOME çocuk süreçten kaldırılmadı.'
}
$plan = & $cli plan --project $project --profile android --prepare-deps --json
if ($LASTEXITCODE -or (Test-Path (Join-Path $local 'Tezgah/Jdk'))) {
    throw 'Android planı yazdı veya çalışmadı.'
}
$plan | ForEach-Object { $_ | ConvertFrom-Json } |
    Where-Object { $_.message -match 'JDK|JAVA_HOME|Android SDK' } |
    ForEach-Object { Write-Host $_.message }
$apks = Join-Path $project 'app/build/outputs/apk/debug'
if (Test-Path $apks) { throw 'Temiz denemede eski APK olmamalı.' }
$cancel = Join-Path $root 'cancel'
$log = & $cli build --project $project --profile android --prepare-deps --trusted --json --cancel-file $cancel
if ($LASTEXITCODE) { $log | Select-Object -Last 16 | Write-Host; throw 'Otomatik JDK ile gerçek Android derlemesi başarısız.' }
$events = $log | ForEach-Object { $_ | ConvertFrom-Json }
$last = $events[-1]
if ($last.kind -ne 'result' -or $last.outputs.Count -ne 1) { throw 'APK sonucu eksik.' }
$events | Where-Object { $_.message -match 'Microsoft JDK|Gradle için JDK|SHA-256' } |
    ForEach-Object { Write-Host $_.message }
$managed = Join-Path (Join-Path $local 'Tezgah') 'Jdk'
$javaExe = @(Get-ChildItem -LiteralPath $managed -Recurse -File -Filter 'java.exe' -ErrorAction SilentlyContinue)
if (!(Test-Path -LiteralPath $managed -PathType Container)) { throw "Yönetilen JDK dizini bulunamadı: $managed" }
if ($javaExe.Count -ne 1) { throw "Yönetilen JDK'da beklenen java.exe yok: $($javaExe.Count)" }
$apk = (Resolve-Path -LiteralPath $last.outputs[0]).Path
if (!(Split-Path $apk -Parent).Equals((Resolve-Path $apks).Path, 'OrdinalIgnoreCase')) { throw 'APK yolu beklenen çıktıda değil.' }
& $cli verify --file $apk --json
if ($LASTEXITCODE) { throw 'Üretilen APK doğrulanamadı.' }
Write-Host 'Windows temiz Java ortamı: resmî JDK indirildi, seçildi ve gerçek APK üretildi.'
