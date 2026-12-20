param([string]$Sdk = $env:ANDROID_HOME, [string]$Key = "$HOME\.android\quota-widget.p12")
$ErrorActionPreference = "Stop"
$PSNativeCommandUseErrorActionPreference = $true
$tools = "$Sdk\build-tools\36.0.0"
$platform = "$Sdk\platforms\android-36\android.jar"
$root = Split-Path $PSScriptRoot
$out = "$root\target\tablet"
if (!(Test-Path -LiteralPath $Key) -or !$env:QUOTA_KEY_PASSWORD) { throw "Specify signing key and QUOTA_KEY_PASSWORD" }
Push-Location $root
try {
    node android-widget/bundle.mjs
    New-Item -ItemType Directory -Force -Path "$out\gen","$out\classes","$out\dex" | Out-Null
    Copy-Item src-tauri/icons/128x128.png "$out\res\drawable\app_icon.png"
    & "$tools\aapt2.exe" compile --dir android-widget/res -o "$out\base.zip"
    & "$tools\aapt2.exe" compile --dir "$out\res" -o "$out\art.zip"
    & "$tools\aapt2.exe" link -I $platform --manifest android-widget/AndroidManifest.xml --java "$out\gen" -o "$out\base.apk" "$out\base.zip" "$out\art.zip"
    $sources = (Get-ChildItem -Path "$out\gen","$PSScriptRoot\src" -Recurse -Filter *.java).FullName
    javac -encoding UTF-8 --release 8 -classpath $platform -d "$out\classes" $sources
    jar --create --file "$out\code.jar" -C "$out\classes" .
    java -cp "$tools\lib\d8.jar" com.android.tools.r8.D8 --lib $platform --min-api 31 --output "$out\dex" "$out\code.jar"
    jar --update --file "$out\base.apk" -C "$out\dex" classes.dex
    & "$tools\zipalign.exe" -f 4 "$out\base.apk" "$out\aligned.apk"
    java -jar "$tools\lib\apksigner.jar" sign --ks $Key --ks-pass env:QUOTA_KEY_PASSWORD --out "$out\quota.apk" "$out\aligned.apk"
    java -jar "$tools\lib\apksigner.jar" verify --verbose "$out\quota.apk"
} finally {
    Pop-Location
}
