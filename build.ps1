param(
    [ValidateSet('build', 'test', 'package')][string]$Action = 'build',
    [string]$LlvmMingw = $env:LLVM_MINGW_ROOT,
    [switch]$Release,
    [string]$Signer,
    [string]$PackageDir,
    [string]$Python = 'python',
    [string[]]$TestArgs = @()
)
$ErrorActionPreference = 'Stop'
if ($Action -eq 'package') {
    if (!$Signer -or !(Test-Path -LiteralPath $Signer -PathType Leaf)) {
        throw 'Pass -Signer pointing to the maintainer sign_manifest.py. Never put a signing key in this repository.'
    }
    $Signer = (Resolve-Path -LiteralPath $Signer).Path
    $Release = $true
}
# The launcher links with an llvm-mingw UCRT toolchain (https://github.com/mstorsjo/llvm-mingw) for the
# x86_64-pc-windows-gnullvm target: `rustup target add x86_64-pc-windows-gnullvm` once.
$linker = if ($LlvmMingw) { Join-Path $LlvmMingw 'bin\x86_64-w64-mingw32-clang.exe' }
if (!$linker -or !(Test-Path -LiteralPath $linker -PathType Leaf)) {
    throw 'Set LLVM_MINGW_ROOT or -LlvmMingw to an unpacked llvm-mingw UCRT toolchain.'
}
# Do not add llvm-mingw/bin to PATH: host build scripts must keep their host compiler.
$env:CARGO_TARGET_X86_64_PC_WINDOWS_GNULLVM_LINKER = [IO.Path]::GetFullPath($linker)
$env:CARGO_TARGET_X86_64_PC_WINDOWS_GNULLVM_RUSTFLAGS = '-C target-feature=+crt-static'
if (!$env:CARGO_TARGET_DIR) {
    $env:CARGO_TARGET_DIR = Join-Path $PSScriptRoot 'target'
}
$cargo = 'cargo'
if ($env:CARGO_HOME -and (Test-Path -LiteralPath (Join-Path $env:CARGO_HOME 'bin\cargo.exe'))) {
    $cargo = Join-Path $env:CARGO_HOME 'bin\cargo.exe'
}
$verb = if ($Action -eq 'package') { 'build' } else { $Action }
$manifest = Join-Path $PSScriptRoot 'Cargo.toml'
$cargoArgs = @($verb, '--locked', '--target', 'x86_64-pc-windows-gnullvm', '--manifest-path', $manifest)
if ($Release) { $cargoArgs += '--release' }
if ($TestArgs) {
    if ($Action -ne 'test') { throw '-TestArgs is only valid with -Action test.' }
    $cargoArgs += $TestArgs
}
& $cargo @cargoArgs
if ($LASTEXITCODE -ne 0 -or $Action -ne 'package') { exit $LASTEXITCODE }

$metadata = & $cargo metadata --offline --locked --no-deps --format-version 1 --manifest-path $manifest
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
$meta = $metadata | ConvertFrom-Json
$package = $meta.packages | Where-Object { $_.name -eq 'osfr-launcher' }
$tag = 'v' + $package.version
if ($tag -notmatch '^v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$') { throw 'Package a stable launcher version.' }
$name = 'osfr-launcher.exe'
$binary = Join-Path $meta.target_directory "x86_64-pc-windows-gnullvm/release/$name"
if (!$PackageDir) { $PackageDir = Join-Path $meta.target_directory "launcher-$tag" }
# Never overwrite a previously signed release or pick up unrelated files for upload.
$out = (New-Item -ItemType Directory -Path $PackageDir -ErrorAction Stop).FullName
try {
    $exe = Join-Path $out $name
    Copy-Item -LiteralPath $binary -Destination $exe
    $size = (Get-Item -LiteralPath $exe).Length
    if ($size -le 0 -or $size -gt 256MB) { throw 'Launcher executable outside updater size limit.' }
    $digest = (Get-FileHash -LiteralPath $exe -Algorithm SHA256).Hash.ToLowerInvariant()
    $entry = [ordered]@{path=$name; asset=$name; size=$size; sha256=$digest}
    $json = [ordered]@{version=1; tag=$tag; files=@($entry)} | ConvertTo-Json -Depth 4
    $file = Join-Path $out 'launcher-manifest.json'
    [IO.File]::WriteAllBytes($file, [Text.Encoding]::UTF8.GetBytes($json))
    & $Python -I $Signer sign $file
    if ($LASTEXITCODE -ne 0 -or !(Test-Path -LiteralPath "$file.sig" -PathType Leaf) -or
        (Get-Item -LiteralPath "$file.sig").Length -ne 64) { throw 'Release signer did not produce a raw Ed25519 signature.' }
} catch {
    # Only remove this invocation's three known outputs.
    foreach ($asset in @($name, 'launcher-manifest.json', 'launcher-manifest.json.sig')) {
        Remove-Item -LiteralPath (Join-Path $out $asset) -ErrorAction SilentlyContinue
    }
    if (!(Get-ChildItem -LiteralPath $out -Force)) { [IO.Directory]::Delete($out) }
    throw
}
Write-Output "Staged $tag in $out. Publish all three files together; nothing was uploaded."
