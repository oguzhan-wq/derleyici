$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false
if (!$IsWindows -or $env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted') {
    throw 'Release kaynak dosyaları yalnızca barındırılan Windows CI ortamında eklenir.'
}
$match = Select-String -LiteralPath Cargo.toml -Pattern '^version\s*=\s*"(\d+)\.(\d+)\.(\d+)"' | Select-Object -First 1
if (!$match) { throw 'Cargo sürümü okunamadı.' }
$versionMatch = $match.Matches[0]
$a = $versionMatch.Groups[1].Value
$b = $versionMatch.Groups[2].Value
$c = $versionMatch.Groups[3].Value
$version = "$a.$b.$c"
$winSdk = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin'
$rc = Get-ChildItem -LiteralPath $winSdk -Directory | Where-Object { $_.Name -match '^\d+(\.\d+){3}$' } |
    Sort-Object { [version]$_.Name } -Descending |
    ForEach-Object { Join-Path $_.FullName 'x64\rc.exe' } |
    Where-Object { Test-Path -LiteralPath $_ } | Select-Object -First 1
if (!$rc) { throw 'Windows SDK kaynak derleyicisi rc.exe bulunamadı.' }
$stage = Join-Path $env:RUNNER_TEMP "tezgah-native-resources-$version"
New-Item -ItemType Directory -Path $stage -Force | Out-Null
$icon = (Resolve-Path installer/tezgah.ico).Path.Replace('\','\\')
foreach ($name in @('tezgah', 'tezgah-masa')) {
    $source = Join-Path $stage "$name.rc"
    $out = Join-Path $stage "$name.res"
    @"
LANGUAGE 0x1f, 0x01
1 ICON "$icon"
1 VERSIONINFO
FILEVERSION $a,$b,$c,0
PRODUCTVERSION $a,$b,$c,0
FILEFLAGSMASK 0x3fL
FILEFLAGS 0x0L
FILEOS 0x40004L
FILETYPE 0x1L
FILESUBTYPE 0x0L
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "041F04B0"
        BEGIN
            VALUE "ProductName", "Tezgah"
            VALUE "FileDescription", "Tezgah - yerel derleme"
            VALUE "FileVersion", "$version"
            VALUE "ProductVersion", "$version"
            VALUE "OriginalFilename", "$name.exe"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x041f, 1200
    END
END
"@ | Set-Content -LiteralPath $source -Encoding ascii
    & $rc /nologo /fo "$out" "$source"
    if ($LASTEXITCODE -or !(Test-Path -LiteralPath $out)) { throw "Kaynak derlenemedi: $name" }
    cargo +stable rustc --locked --release --bin $name -- "-Clink-arg=$out"
    if ($LASTEXITCODE) { throw "Kaynaklı EXE derlenemedi: $name" }
    $info = (Get-Item -LiteralPath "target/release/$name.exe").VersionInfo
    if ("$($info.FileMajorPart).$($info.FileMinorPart).$($info.FileBuildPart)" -ne $version -or
        $info.OriginalFilename -ne "$name.exe") { throw "EXE sürüm kaynağı doğrulanamadı: $name" }
}
