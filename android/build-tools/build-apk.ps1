# Qingzhou Android build (no Gradle).
#
# Needs, all outside the repo:
#   ANDROID_SDK   Android SDK with platform-tools, build-tools, platforms;android-34
#   ANDROID_NDK   NDK r26+ (for the aarch64-linux-android target)
#   RUST          rustup with target aarch64-linux-android
#   JAVA_HOME     JDK 17+ (javac; d8 comes from build-tools)
#
# Usage:  pwsh -File android/build-tools/build-apk.ps1 -OutDir dist
param(
    [string]$OutDir = "dist",
    [string]$Abi = "arm64-v8a",
    [string]$MinSdk = "26",
    [string]$TargetSdk = "34",
    [string]$VersionCode = "38",
    [string]$VersionName = "0.38.0",
    [string]$ApkName = "qingzhou-v38.apk"
)

$ErrorActionPreference = "Stop"
$Here = Split-Path -Parent $MyInvocation.MyCommand.Path
$Android = Split-Path -Parent $Here
$Root = Split-Path -Parent $Android
$Core = Join-Path $Root "core"
$App = Join-Path $Android "app"
$Out = Join-Path $Android $OutDir

function Need($name, $path) {
    if (-not $path -or -not (Test-Path $path)) { throw "$name not set or missing: $path" }
}

Need "ANDROID_SDK" $env:ANDROID_SDK
Need "ANDROID_NDK" $env:ANDROID_NDK
Need "JAVA_HOME" $env:JAVA_HOME

$BuildToolsDir = Get-ChildItem (Join-Path $env:ANDROID_SDK "build-tools") -Directory |
    Sort-Object Name -Descending | Select-Object -First 1
if (-not $BuildToolsDir) { throw "no build-tools under ANDROID_SDK" }
$BT = $BuildToolsDir.FullName
$Platform = Join-Path $env:ANDROID_SDK "platforms\android-$TargetSdk"
Need "platform android-$TargetSdk" $Platform

$Target = "aarch64-linux-android"
$Api = [int]$MinSdk

Write-Host "== 1/6 rust core ($Abi) =="
# NDK ships clang.exe plus per-API wrapper .cmd files; cc-rs cannot use the .cmd wrappers,
# so point CC/linker at clang.exe and pass the API level through --target.
$Bin = Join-Path $env:ANDROID_NDK "toolchains\llvm\prebuilt\windows-x86_64\bin"
$Clang = Join-Path $Bin "clang.exe"
if (-not (Test-Path $Clang)) { throw "NDK clang not found: $Clang" }
$env:CC_aarch64_linux_android = $Clang
$env:AR_aarch64_linux_android = Join-Path $Bin "llvm-ar.exe"
$env:CFLAGS_aarch64_linux_android = "--target=$Target$Api"
$env:CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER = $Clang
$env:RUSTFLAGS = "-C link-arg=--target=$Target$Api"
Push-Location $Core
try {
    # Prefer the toolchain under CARGO_HOME when present; PowerShell PATH lookup
    # can be unreliable in stripped subprocess environments.
    $CargoBin = if ($env:CARGO_HOME) { Join-Path $env:CARGO_HOME "bin" } else { "" }
    $RustupExe = if ($CargoBin -and (Test-Path (Join-Path $CargoBin "rustup.exe"))) { Join-Path $CargoBin "rustup.exe" } else { "rustup" }
    $CargoExe = if ($CargoBin -and (Test-Path (Join-Path $CargoBin "cargo.exe"))) { Join-Path $CargoBin "cargo.exe" } else { "cargo" }
    $InstalledTargets = & $RustupExe target list --installed 2>&1 | Out-String
    if ($InstalledTargets -notmatch [regex]::Escape($Target)) {
        & $RustupExe target add $Target
        if ($LASTEXITCODE -ne 0) { throw "rustup target add failed" }
    }
    & $CargoExe build --release --target $Target
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }
} finally { Pop-Location }
$So = Join-Path $Core "target\$Target\release\qingzhou"
if (-not (Test-Path $So)) { throw "core executable not built: $So" }

Write-Host "== 2/6 staging =="
# Only clear intermediates; previously built APKs in $Out must survive.
if (Test-Path $Out) {
    Get-ChildItem $Out -Force | Where-Object {
        $_.Name -ne "qingzhou.apk" -and $_.Name -notmatch '^qingzhou-v\d+\.apk$'
    } | Remove-Item -Recurse -Force
}
New-Item -ItemType Directory -Force -Path $Out | Out-Null
$Stage = Join-Path $Out "stage"
$LibDir = Join-Path $Stage "lib\$Abi"
$SdkLibs = @(Get-ChildItem (Join-Path $Android "libs") -Filter *.jar | ForEach-Object { $_.FullName })
$Classes = Join-Path $Out "classes"
$Dex = Join-Path $Out "dex"
$Gen = Join-Path $Out "gen"
New-Item -ItemType Directory -Force -Path $LibDir, $Classes, $Dex, $Gen | Out-Null
# The core is an executable, so it ships as libqingzhou.so and is exec'd from nativeLibraryDir.
Copy-Item $So (Join-Path $LibDir "libqingzhou.so")

Write-Host "== 3/6 aapt2 compile+link (resources + R.java) =="
# Generate R.java before javac: v35 QzOverlay uses R.id.qz_overlay_* resources.
$ResZip = Join-Path $Out "res.zip"
& (Join-Path $BT "aapt2.exe") compile --dir (Join-Path $App "src\main\res") -o $ResZip
if ($LASTEXITCODE -ne 0) { throw "aapt2 compile failed" }
$Unsigned = Join-Path $Out "qingzhou-unsigned.apk"
& (Join-Path $BT "aapt2.exe") link -I (Join-Path $Platform "android.jar") --manifest (Join-Path $App "src\main\AndroidManifest.xml") --min-sdk-version $MinSdk --target-sdk-version $TargetSdk --version-code $VersionCode --version-name $VersionName --java $Gen -o $Unsigned $ResZip
if ($LASTEXITCODE -ne 0) { throw "aapt2 link failed" }

Write-Host "== 4/6 javac =="
$Src = @(Get-ChildItem (Join-Path $App "src\main\java") -Recurse -Filter *.java | ForEach-Object { $_.FullName })
$RJava = Get-ChildItem $Gen -Recurse -Filter R.java | ForEach-Object { $_.FullName }
$SrcList = Join-Path $Out "sources.txt"
Set-Content -Path $SrcList -Value (@($Src) + @($RJava)) -Encoding ascii
$CompileCp = @((Join-Path $Platform "android.jar")) + $SdkLibs
& (Join-Path $env:JAVA_HOME "bin\javac.exe") -encoding UTF-8 -source 8 -target 8 -nowarn -classpath ($CompileCp -join ';') -d $Classes "@$SrcList"
if ($LASTEXITCODE -ne 0) { throw "javac failed" }

Write-Host "== 5/6 d8 + package =="
# Pass a jar instead of individual .class paths: Windows cmd.exe truncates
# command lines over ~8K chars, and v33+ has dozens of classes with long paths.
$ClassesJar = Join-Path $Out "classes.jar"
& (Join-Path $env:JAVA_HOME "bin\jar.exe") cf $ClassesJar -C $Classes .
if ($LASTEXITCODE -ne 0) { throw "jar failed" }
$D8Inputs = @($ClassesJar) + $SdkLibs
& (Join-Path $BT "d8.bat") --min-api $MinSdk --output $Dex @D8Inputs
if ($LASTEXITCODE -ne 0) { throw "d8 failed" }

Add-Type -AssemblyName System.IO.Compression.FileSystem
$Zip = [System.IO.Compression.ZipFile]::Open($Unsigned, 'Update')
try {
    [System.IO.Compression.ZipFileExtensions]::CreateEntryFromFile($Zip, (Join-Path $Dex "classes.dex"), "classes.dex") | Out-Null
    [System.IO.Compression.ZipFileExtensions]::CreateEntryFromFile($Zip, (Join-Path $LibDir "libqingzhou.so"), "lib/$Abi/libqingzhou.so") | Out-Null
} finally { $Zip.Dispose() }

Write-Host "== 6/6 zipalign + sign =="
$Aligned = Join-Path $Out "qingzhou-aligned.apk"
& (Join-Path $BT "zipalign.exe") -f -p 4 $Unsigned $Aligned
if ($LASTEXITCODE -ne 0) { throw "zipalign failed" }

$Key = $env:QZ_KEYSTORE
if (-not $Key -or -not (Test-Path $Key)) {
    Write-Host "no keystore: set QZ_KEYSTORE and QZ_KEYSTORE_PASS to sign, or use the unsigned apk."
    Write-Host "unsigned apk: $Aligned"
    exit 0
}
$Signed = Join-Path $Out $ApkName
& (Join-Path $BT "apksigner.bat") sign --ks $Key --ks-pass "pass:$($env:QZ_KEYSTORE_PASS)" --out $Signed $Aligned
if ($LASTEXITCODE -ne 0) { throw "apksigner failed" }
& (Join-Path $BT "apksigner.bat") verify --print-certs $Signed
Write-Host "signed apk: $Signed"
