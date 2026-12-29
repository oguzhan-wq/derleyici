# Install and uninstall only in a fresh hosted Windows Actions runner.
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false
if (!$IsWindows -or $env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted') {
    throw 'Bu kurulum denemesi yalnızca GitHub tarafından barındırılan geçici Windows makinesinde çalışır.'
}
$version = '0.3.0'
$bin = (Resolve-Path 'target/release').Path
$out = Join-Path $PWD 'teslim'
$setup = Join-Path $out "Tezgah-$version-Kurulum-x64.exe"
$installDir = Join-Path $env:RUNNER_TEMP "Tezgah Deneme $([guid]::NewGuid().ToString('N'))"
$reg = [Microsoft.Win32.RegistryKey]::OpenBaseKey('CurrentUser', 'Registry32')
$appKey = 'Software\Tezgah'
$uninstallKey = 'Software\Microsoft\Windows\CurrentVersion\Uninstall\Tezgah'
$links = Join-Path ([Environment]::GetFolderPath('Programs')) 'Tezgah'
if ($reg.OpenSubKey($appKey) -or $reg.OpenSubKey($uninstallKey) -or (Test-Path -LiteralPath $links)) {
    throw 'Önceden kurulu uygulamaya dokunulmadı.'
}
$nsis = Join-Path ${env:ProgramFiles(x86)} 'NSIS\makensis.exe'
if (!(Test-Path -LiteralPath $nsis)) {
    choco install nsis --yes --no-progress
    if ($LASTEXITCODE) { throw 'NSIS kurulamadı.' }
}
if (!(Test-Path -LiteralPath $nsis)) {
    $nsis = (Get-Command makensis.exe -ErrorAction Stop).Source
}
New-Item -ItemType Directory -Path $out | Out-Null
Push-Location installer
try {
    & $nsis /INPUTCHARSET UTF8 "/DBIN_DIR=$bin" "/DOUT_FILE=$setup" Tezgah.nsi
    if ($LASTEXITCODE -or !(Test-Path -LiteralPath $setup)) { throw 'NSIS paketi oluşmadı.' }
} finally { Pop-Location }

# NSIS requires /D= as the last argument, unquoted even when it contains spaces.
$p = Start-Process -FilePath $setup -ArgumentList "/S /D=$installDir" -Wait -PassThru
if ($p.ExitCode) { throw "Kurulum başarısız: $($p.ExitCode)" }
foreach ($name in 'tezgah.exe','tezgah-masa.exe') {
    if ((Get-FileHash "$installDir\$name").Hash -ne (Get-FileHash "$bin\$name").Hash) {
        throw "Kurulum dosyası değişmiş: $name"
    }
}
$registration = $reg.OpenSubKey($uninstallKey)
if (!$registration -or $registration.GetValue('DisplayVersion') -ne $version -or
    $registration.GetValue('InstallLocation') -ne $installDir -or
    $registration.GetValue('UninstallString') -ne ('"{0}\Kaldir.exe"' -f $installDir)) {
    throw 'Kaldırma kaydı eksik ya da hatalı.'
}
$registration.Dispose()
foreach ($path in "$installDir\BASLA.md","$installDir\Kaldir.exe","$links\Tezgah.lnk","$links\Kaldir.lnk") {
    if (!(Test-Path -LiteralPath $path -PathType Leaf)) { throw "Eksik dosya: $path" }
}
$reported = & "$installDir\tezgah.exe" --version
if ($LASTEXITCODE -or $reported -notlike "* $version") { throw 'Kurulan sürüm yanlış.' }
& "$installDir\tezgah.exe" doctor
if ($LASTEXITCODE) { throw 'Kurulumdan gelen CLI başlamadı.' }
$gui = Start-Process -FilePath "$installDir\tezgah-masa.exe" -PassThru
try {
    Start-Sleep -Seconds 3
    if ($gui.HasExited) { throw 'Masaüstü uygulaması açılışta kapandı.' }
} finally {
    if (!$gui.HasExited) {
        $null = $gui.CloseMainWindow()
        if (!$gui.WaitForExit(5000)) { $gui.Kill(); $gui.WaitForExit() }
    }
    $gui.Dispose()
}

# A removed application must not take local settings or user-created output with it.
$settings = $reg.OpenSubKey($appKey, $true)
if (!$settings -or $settings.GetValue('InstallDir') -ne $installDir) { throw 'Kurulum kaydı eksik.' }
$settings.SetValue('TestPreference', 'keep')
$settings.Dispose()
$sentinel = Join-Path $installDir 'deneme-cikti.txt'
Set-Content -LiteralPath $sentinel -Value 'keep' -NoNewline
$p = Start-Process -FilePath "$installDir\Kaldir.exe" -ArgumentList '/S' -Wait -PassThru
if ($p.ExitCode) { throw "Kaldırma başarısız: $($p.ExitCode)" }
foreach ($name in 'tezgah.exe','tezgah-masa.exe','Kaldir.exe','BASLA.md') {
    if (Test-Path -LiteralPath "$installDir\$name") { throw "Kaldırılmamış dosya: $name" }
}
if ((Test-Path -LiteralPath $links) -or $reg.OpenSubKey($uninstallKey)) {
    throw 'Kaldırmadan sonra kısayol veya kayıt kaldı.'
}
$settings = $reg.OpenSubKey($appKey)
if (!$settings -or $settings.GetValue('TestPreference') -ne 'keep' -or $settings.GetValue('InstallDir') -or
    (Get-Content -LiteralPath $sentinel -Raw) -ne 'keep') {
    throw 'Kaldırma işlemi beklenmeyen bir kullanıcı verisi değişikliği yaptı.'
}
$settings.Dispose()
$reg.Dispose()
("{0}  *{1}" -f (Get-FileHash $setup).Hash.ToLowerInvariant(), (Split-Path $setup -Leaf)) |
    Set-Content -Encoding ascii (Join-Path $out 'SHA256SUMS.txt')
'Windows: kurulum, ikili dosya sağlaması, CLI, arayüz açılışı, kaldırma ve kişisel dosya koruması geçti.' |
    Add-Content -LiteralPath $env:GITHUB_STEP_SUMMARY -Encoding utf8
