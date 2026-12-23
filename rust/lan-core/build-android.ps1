# Cross-compile the Rust transfer engine for Android arm64 and copy liblan_core.so
# into the app's jniLibs so Gradle packages it into the APK.
#
# Requirements:
#   - Rust (rustup) with the aarch64-linux-android target:
#       rustup target add aarch64-linux-android
#   - Android NDK (default D:\Android\ndk\23.2.8568313; override with -Ndk)
#   - The target dir must be an ASCII path on Windows (the GNU/NDK linkers choke
#     on non-ASCII output paths such as the Chinese project folder), hence the
#     default C:\lanp-target.
#
# Usage:
#   powershell -ExecutionPolicy Bypass -File rust\lan-core\build-android.ps1
param(
    [string]$Ndk = 'D:\Android\ndk\23.2.8568313',
    [string]$TargetDir = 'C:\lanp-target'
)
$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$linker = Join-Path $Ndk 'toolchains\llvm\prebuilt\windows-x86_64\bin\aarch64-linux-android28-clang.cmd'
if (-not (Test-Path $linker)) { throw "NDK linker not found: $linker" }
$env:CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER = $linker
$env:CARGO_TARGET_DIR = $TargetDir
Push-Location $PSScriptRoot
try {
    cargo build --target aarch64-linux-android --release
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed ($LASTEXITCODE)" }
} finally {
    Pop-Location
}
$so = Join-Path $TargetDir 'aarch64-linux-android\release\liblan_core.so'
$dest = Join-Path $repo 'app\app\src\main\jniLibs\arm64-v8a\liblan_core.so'
Copy-Item $so $dest -Force
Write-Host "[OK] $dest ($((Get-Item $dest).Length) bytes)"
Write-Host "Host tests:  cd rust/lan-core; cargo test --release -- --test-threads=1   (use an ASCII CARGO_TARGET_DIR if you hit linker path errors)"
