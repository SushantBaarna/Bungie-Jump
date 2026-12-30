[CmdletBinding()]
param([switch]$NoLaunch, [switch]$CheckOnly, [switch]$RefreshModels, [switch]$StartIfCurrent)
$ErrorActionPreference = 'Stop'
Set-Location -LiteralPath $PSScriptRoot
$env:Path = "$env:USERPROFILE\.cargo\bin;$env:Path"
$env:BUNGIE_MODELS = Join-Path $PSScriptRoot 'models'
$env:CARGO_TARGET_DIR = Join-Path $env:LOCALAPPDATA 'BungieJumpRust\target'
$pack = 'sherpa-onnx-moonshine-base-en-int8'
$base = 'https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models'
$files = @('preprocess.onnx','encode.int8.onnx','uncached_decode.int8.onnx','cached_decode.int8.onnx','tokens.txt','test_wavs\0.wav')
$asr = Join-Path $env:BUNGIE_MODELS $pack
$vad = Join-Path $env:BUNGIE_MODELS 'silero_vad.onnx'
$exe = Join-Path $env:CARGO_TARGET_DIR 'release\bungie-jump.exe'
$localBuild = Join-Path $PSScriptRoot 'release\bungie-jump.exe'
$localMarker = Join-Path $PSScriptRoot 'release\verified.txt'
$marker = Join-Path $env:LOCALAPPDATA 'BungieJumpRust\verified.txt'
function Test-ModelPack([string]$Folder) {
    foreach ($name in $files) {
        $p = Join-Path $Folder $name
        if (!(Test-Path -LiteralPath $p -PathType Leaf) -or (Get-Item -LiteralPath $p).Length -lt 128) {return $false}
    }
    return $true
}
function Get-ReleaseFile([string]$Name,[string]$Destination) {
    Write-Host "Downloading $Name"
    & curl.exe --proto '=https' --proto-redir '=https' --retry 2 --location --fail --output "$Destination.part" "$base/$Name"
    if ($LASTEXITCODE -ne 0) {throw "Cannot download $Name. Check GitHub access and run setup again."}
    if ((Get-Item -LiteralPath "$Destination.part").Length -lt 100000) {throw "Incomplete download of $Name"}
    Move-Item -LiteralPath "$Destination.part" -Destination $Destination -Force
}
if ($CheckOnly) {
    [pscustomobject]@{
        Rust = [bool](Get-Command rustc.exe -ErrorAction SilentlyContinue)
        Cargo = [bool](Get-Command cargo.exe -ErrorAction SilentlyContinue)
        Moonshine = Test-ModelPack $asr
        Silero = Test-Path -LiteralPath $vad
        Application = (Test-Path -LiteralPath $exe) -or (Test-Path -LiteralPath $localBuild)
        Cohere = Test-Path -LiteralPath (Join-Path $env:USERPROFILE 'AppData\Local\BUADive-Computer\voice-0.6\cohere-transcribe-2.0-nano-Q4_K_M.gguf')
    } | Format-List
    return
}
if (![Environment]::Is64BitOperatingSystem) {throw '64-bit Windows is required'}
$inputs = @(Get-ChildItem -LiteralPath (Join-Path $PSScriptRoot 'src') -Filter '*.rs' -File | Sort-Object Name)
$inputs += @(Get-Item -LiteralPath 'Cargo.toml','setup.ps1')
if (Test-Path -LiteralPath 'Cargo.lock') { $inputs += Get-Item -LiteralPath 'Cargo.lock' }
$fingerprint = (($inputs | Get-FileHash -Algorithm SHA256).Hash -join ':')
if ($StartIfCurrent -and !$RefreshModels -and !$NoLaunch -and (Test-Path -LiteralPath $localBuild) -and
    (Test-Path -LiteralPath $localMarker) -and (Test-Path -LiteralPath $vad) -and (Test-ModelPack $asr) -and
    (Get-Content -LiteralPath $localMarker -Raw).Trim() -eq $fingerprint) {
    & $localBuild
    if ($LASTEXITCODE -ne 0) {throw "Local build exited with code $LASTEXITCODE"}
    return
}
if ($StartIfCurrent -and !$RefreshModels -and !$NoLaunch -and (Test-Path -LiteralPath $exe) -and
    (Test-Path -LiteralPath $marker) -and (Test-Path -LiteralPath $vad) -and (Test-ModelPack $asr) -and
    (Get-Content -LiteralPath $marker -Raw).Trim() -eq $fingerprint) {
    & $exe
    if ($LASTEXITCODE -ne 0) {throw "Application failed with exit code $LASTEXITCODE. Run setup.ps1 again."}
    return
}
if (!(Get-Command cargo.exe -ErrorAction SilentlyContinue)) {
    Write-Host 'Installing Rust through Windows Package Manager for this Windows user.'
    try {
        & winget.exe install --id Rustlang.Rustup --exact --source winget --scope user
    } catch { Write-Warning $_.Exception.Message }
    if (!(Get-Command cargo.exe -ErrorAction SilentlyContinue)) {
        Write-Host 'Trying the official x64 Rust installer with its published SHA-256 checksum.'
        $url = 'https://static.rust-lang.org/rustup/dist/x86_64-pc-windows-msvc/rustup-init.exe'
        $installer = Join-Path $env:TEMP ('bungie-rustup-' + [guid]::NewGuid().ToString() + '.exe')
        $expected = & curl.exe --fail --silent --show-error --proto '=https' "$url.sha256"
        if ($LASTEXITCODE -eq 0 -and $expected -match '^([A-Fa-f0-9]{64})') {
            $hash = $Matches[1]
            & curl.exe --fail --proto '=https' --output $installer $url
            if ($LASTEXITCODE -ne 0 -or (Get-FileHash -LiteralPath $installer -Algorithm SHA256).Hash -ne $hash) {
                throw 'Rust installer download or integrity check failed.'
            }
            & $installer -y --profile minimal --default-toolchain stable-x86_64-pc-windows-msvc
        }
    }
    if (!(Get-Command cargo.exe -ErrorAction SilentlyContinue)) {
        throw 'Rust was not installed. Install the x64 MSVC toolchain from https://rust-lang.org/install/ and re-run Start.cmd.'
    }
}
if (Get-Command rustup.exe -ErrorAction SilentlyContinue) {
    & rustup.exe run stable-x86_64-pc-windows-msvc rustc --version
    if ($LASTEXITCODE -ne 0) {
        & rustup.exe toolchain install stable-x86_64-pc-windows-msvc --profile minimal
        if ($LASTEXITCODE -ne 0) {throw 'Rust MSVC toolchain installation failed.'}
    }
    $env:RUSTUP_TOOLCHAIN = 'stable-x86_64-pc-windows-msvc'
}
[void](New-Item -ItemType Directory -Path $env:BUNGIE_MODELS -Force)
$cache = Join-Path $env:LOCALAPPDATA 'BungieJumpRust\downloads'
[void](New-Item -ItemType Directory -Path $cache -Force)
if ($RefreshModels -or !(Test-ModelPack $asr)) {
    $archive = Join-Path $cache "$pack.tar.bz2"
    if ($RefreshModels -or !(Test-Path -LiteralPath $archive)) {
        Get-ReleaseFile "$pack.tar.bz2" $archive
    }
    $entries = & tar.exe -tf $archive
    if ($LASTEXITCODE -ne 0) {throw 'Archive invalid. Run setup.ps1 -RefreshModels.'}
    if ($entries | Where-Object { $_ -notlike "$pack/*" -or $_ -match '(^|/)\.\.(/|$)|\\|:' }) {throw 'Unexpected archive contents'}
    & tar.exe -xf $archive -C $env:BUNGIE_MODELS
    if ($LASTEXITCODE -ne 0 -or !(Test-ModelPack $asr)) {throw 'Incomplete Moonshine pack. Run setup.ps1 -RefreshModels.'}
}
if ($RefreshModels -or !(Test-Path -LiteralPath $vad) -or (Get-Item -LiteralPath $vad).Length -lt 100000) {
    Get-ReleaseFile 'silero_vad.onnx' $vad
}
Write-Host 'Building the native Windows app. The first build may take several minutes.'
& cargo.exe build --release
if ($LASTEXITCODE -ne 0) {throw 'Build failed. Check the compiler messages above and verify the Visual Studio C++ workload.'}
& cargo.exe test --release
if ($LASTEXITCODE -ne 0) {throw 'Unit tests failed.'}
Write-Host 'Checking the selected local speech engine with a supplied test recording. No microphone is used.'
& $exe --test-voice
if ($LASTEXITCODE -ne 0) {throw 'The voice check failed. Check the model files and runtime DLLs.'}
Set-Content -LiteralPath $marker -Value $fingerprint -Encoding ASCII
if (!$NoLaunch) {
    & $exe
    if ($LASTEXITCODE -ne 0) {throw "Bungie Jump stopped with exit code $LASTEXITCODE"}
}
