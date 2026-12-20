param(
    [ValidateSet("portable", "installer")]
    [string]$Target = "portable",
    [string]$Features = $env:JU_FEATURES,
    [string]$OutputName = "ju.exe",
    [switch]$BundleCudaRuntime,
    [switch]$NoPause
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

if ([string]::IsNullOrWhiteSpace($OutputName) -or $OutputName -match '[\\/]' -or $OutputName -eq "." -or $OutputName -eq "..") {
    throw "OutputName must be a plain file name."
}

$RepoRoot = Split-Path -Parent $PSScriptRoot
$DistDir = Join-Path $RepoRoot "dist"
$BuildDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $RepoRoot "target" }
New-Item -ItemType Directory -Force -Path $DistDir | Out-Null

function Initialize-MsvcX64Env {
    param([string]$VsEditionDir)

    $MsvcRoot = Join-Path $VsEditionDir "VC\Tools\MSVC"
    $LatestMsvc = Get-ChildItem -LiteralPath $MsvcRoot -Directory -ErrorAction SilentlyContinue |
        Sort-Object Name -Descending |
        Select-Object -First 1
    if ($null -eq $LatestMsvc) {
        throw ("No MSVC toolset found under {0}" -f $MsvcRoot)
    }

    $MsvcDir = $LatestMsvc.FullName
    $MsvcBin = Join-Path $MsvcDir "bin\Hostx64\x64"
    $MsvcInclude = Join-Path $MsvcDir "include"
    $MsvcLib = Join-Path $MsvcDir "lib\x64"

    $WinSdkRoot = "C:\Program Files (x86)\Windows Kits\10"
    $WinSdkIncludeRoot = Join-Path $WinSdkRoot "Include"
    $LatestSdk = Get-ChildItem -LiteralPath $WinSdkIncludeRoot -Directory -Filter "10.*" -ErrorAction SilentlyContinue |
        Sort-Object Name -Descending |
        Select-Object -First 1
    if ($null -eq $LatestSdk) {
        throw ("No Windows 10 SDK found under {0}" -f $WinSdkIncludeRoot)
    }

    $SdkVer = $LatestSdk.Name
    $SdkBin = Join-Path $WinSdkRoot ("bin\{0}\x64" -f $SdkVer)

    $IncludeDirs = @(
        $MsvcInclude,
        (Join-Path $WinSdkRoot ("Include\{0}\ucrt" -f $SdkVer)),
        (Join-Path $WinSdkRoot ("Include\{0}\um" -f $SdkVer)),
        (Join-Path $WinSdkRoot ("Include\{0}\shared" -f $SdkVer)),
        (Join-Path $WinSdkRoot ("Include\{0}\winrt" -f $SdkVer)),
        (Join-Path $WinSdkRoot ("Include\{0}\cppwinrt" -f $SdkVer))
    ) | Where-Object { Test-Path -LiteralPath $_ }

    $LibDirs = @(
        $MsvcLib,
        (Join-Path $WinSdkRoot ("Lib\{0}\ucrt\x64" -f $SdkVer)),
        (Join-Path $WinSdkRoot ("Lib\{0}\um\x64" -f $SdkVer))
    ) | Where-Object { Test-Path -LiteralPath $_ }

    $BinDirs = @($MsvcBin, $SdkBin) | Where-Object { Test-Path -LiteralPath $_ }

    if ($BinDirs.Count -gt 0) {
        $env:PATH = (($BinDirs -join ";") + ";" + $env:PATH)
    }
    $env:INCLUDE = if ($env:INCLUDE) { ($IncludeDirs -join ";") + ";" + $env:INCLUDE } else { $IncludeDirs -join ";" }
    $env:LIB = if ($env:LIB) { ($LibDirs -join ";") + ";" + $env:LIB } else { $LibDirs -join ";" }
}

function Initialize-SanitizedPath {
    $CleanEntries = @()
    foreach ($Entry in ($env:PATH -split ";")) {
        $Normalized = $Entry.Replace('"', "").Trim()
        if ($Normalized -ne "") {
            $CleanEntries += $Normalized
        }
    }

    $CargoBin = if ($env:CARGO_HOME -and $env:CARGO_HOME.Trim() -ne "") {
        Join-Path $env:CARGO_HOME "bin"
    }
    elseif ($env:USERPROFILE -and $env:USERPROFILE.Trim() -ne "") {
        Join-Path $env:USERPROFILE ".cargo\bin"
    }
    else {
        $null
    }

    if ($CargoBin -and (Test-Path -LiteralPath $CargoBin)) {
        $CleanEntries = @($CargoBin) + @($CleanEntries | Where-Object { $_ -ne $CargoBin })
    }

    $env:PATH = $CleanEntries -join ";"
}

$ExitCode = 0
Push-Location $RepoRoot
try {
    Initialize-SanitizedPath

    $VsEditions = @("BuildTools", "Community", "Professional", "Enterprise")
    $VsRoots = @(
        "C:\Program Files (x86)\Microsoft Visual Studio\2022",
        "C:\Program Files\Microsoft Visual Studio\2022"
    )

    $HasVsCudaIntegration = $false
    $VsMsvcEditionDir = $null
    $VsCmakeDir = $null
    foreach ($VsRoot in $VsRoots) {
        foreach ($Edition in $VsEditions) {
            $EditionDir = Join-Path $VsRoot $Edition
            if (-not (Test-Path -LiteralPath $EditionDir)) { continue }

            if (-not $HasVsCudaIntegration) {
                $BuildCustDir = Join-Path $EditionDir "MSBuild\Microsoft\VC\v170\BuildCustomizations"
                if (Test-Path -LiteralPath $BuildCustDir) {
                    $CudaProps = @(Get-ChildItem -LiteralPath $BuildCustDir -Filter "CUDA*.props" -ErrorAction SilentlyContinue)
                    if ($CudaProps.Count -gt 0) {
                        $HasVsCudaIntegration = $true
                    }
                }
            }
            if ($null -eq $VsMsvcEditionDir) {
                $CandidateMsvcRoot = Join-Path $EditionDir "VC\Tools\MSVC"
                if (Test-Path -LiteralPath $CandidateMsvcRoot) {
                    $VsMsvcEditionDir = $EditionDir
                }
            }
            if ($null -eq $VsCmakeDir) {
                $CandidateCmake = Join-Path $EditionDir "Common7\IDE\CommonExtensions\Microsoft\CMake\CMake\bin"
                if (Test-Path -LiteralPath (Join-Path $CandidateCmake "cmake.exe")) {
                    $VsCmakeDir = $CandidateCmake
                }
            }
        }
    }

    $HasNinja = ($null -ne (Get-Command "ninja" -ErrorAction SilentlyContinue))
    $HasNvcc = ($null -ne (Get-Command "nvcc" -ErrorAction SilentlyContinue))
    if (-not $HasNvcc -and $env:CUDA_PATH) {
        $HasNvcc = Test-Path -LiteralPath (Join-Path $env:CUDA_PATH "bin\nvcc.exe")
    }

    $RawFeatures = if ($null -eq $Features) { "" } else { $Features.Trim() }
    if ($RawFeatures -eq "") {
        $EffectiveFeatures = if ($HasNvcc -and ($HasVsCudaIntegration -or ($HasNinja -and $null -ne $VsMsvcEditionDir))) {
            "cuda"
        } else {
            "real-whisper"
        }
    }
    elseif ($RawFeatures -eq "none") {
        $EffectiveFeatures = ""
    }
    else {
        $EffectiveFeatures = $RawFeatures
    }

    $NeedsWhisper = ($EffectiveFeatures -match "(^|[,\s])(real-whisper|cuda)([,\s]|$)")
    $NeedsOnnx = ($EffectiveFeatures -match "(^|[,\s])onnx-asr([,\s]|$)")
    $NeedsCuda = ($EffectiveFeatures -match "(^|[,\s])cuda([,\s]|$)")
    $CudaResources = @{}
    if ($BundleCudaRuntime) {
        if (-not $NeedsCuda -or -not $env:JU_CUDA_RUNTIME_DIR) {
            throw "CUDA runtime bundling requires the cuda feature and JU_CUDA_RUNTIME_DIR."
        }
        foreach ($Name in @("cudart64_12.dll", "cublas64_12.dll", "cublasLt64_12.dll", "cuda_cudart-LICENSE.txt", "libcublas-LICENSE.txt")) {
            $Path = (Resolve-Path -LiteralPath (Join-Path $env:JU_CUDA_RUNTIME_DIR $Name)).Path.Replace('\', '/')
            $CudaResources[$Path] = $Name
        }
    }
    if ($NeedsWhisper -and $NeedsOnnx) {
        # Match the MSVC runtime used by sherpa-onnx's static Windows libraries.
        $env:CMAKE_POLICY_DEFAULT_CMP0091 = "NEW"
        $env:CMAKE_MSVC_RUNTIME_LIBRARY = "MultiThreaded"
        $BuildDir = Join-Path $BuildDir "onnx-asr"
        $env:CARGO_TARGET_DIR = $BuildDir
    }
    elseif ($NeedsOnnx) {
        $BuildDir = Join-Path $BuildDir "onnx"
        $env:CARGO_TARGET_DIR = $BuildDir
    }

    if ($NeedsCuda -and -not $HasVsCudaIntegration) {
        if ($HasNinja -and ($null -ne $VsMsvcEditionDir)) {
            Initialize-MsvcX64Env -VsEditionDir $VsMsvcEditionDir
            $env:CMAKE_GENERATOR = "Ninja"
            $env:CC = "cl.exe"
            $env:CXX = "cl.exe"
        }
        else {
            throw "CUDA build requested, but neither VS CUDA BuildCustomizations nor Ninja + MSVC was found."
        }
    }

    if ($NeedsWhisper) {
        if (-not $env:LIBCLANG_PATH -or $env:LIBCLANG_PATH.Trim() -eq "") {
            $ClangCandidates = @(
                "C:\Program Files\LLVM\bin",
                "C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\VC\Tools\Llvm\x64\bin",
                "C:\Program Files\Microsoft Visual Studio\2022\Community\VC\Tools\Llvm\x64\bin"
            )
            foreach ($Candidate in $ClangCandidates) {
                if (Test-Path -LiteralPath (Join-Path $Candidate "libclang.dll")) {
                    $env:LIBCLANG_PATH = $Candidate
                    break
                }
            }
        }

        if ($null -ne $VsCmakeDir) {
            $env:PATH = "$VsCmakeDir;$env:PATH"
        }

        if ([string]::IsNullOrWhiteSpace($env:CL)) {
            $env:CL = "/utf-8"
        }
        elseif ($env:CL -notmatch "(^|\s)/utf-8(\s|$)") {
            $env:CL = "$env:CL /utf-8"
        }
        $env:CCACHE_DISABLE = "1"
    }

    Write-Host "========================================"
    Write-Host ("ju Windows Build ({0})" -f $Target)
    if ($EffectiveFeatures -ne "") {
        Write-Host ("Features: {0}" -f $EffectiveFeatures)
    }
    else {
        Write-Host "Features: (none / stub)"
    }
    if ($env:LIBCLANG_PATH) {
        Write-Host ("LIBCLANG_PATH: {0}" -f $env:LIBCLANG_PATH)
    }
    if ($env:CMAKE_GENERATOR) {
        Write-Host ("CMAKE_GENERATOR: {0}" -f $env:CMAKE_GENERATOR)
    }
    if ($env:CL) {
        Write-Host ("CL: {0}" -f $env:CL)
    }
    $CmakeCmd = Get-Command "cmake" -ErrorAction SilentlyContinue
    if ($null -ne $CmakeCmd) {
        Write-Host ("CMake: {0}" -f $CmakeCmd.Source)
    }
    Write-Host "========================================"

    if ($Target -eq "portable") {
        $cargoArgs = @("build", "--release", "-p", "ju")
        if ($EffectiveFeatures -ne "") {
            $cargoArgs += @("--features", $EffectiveFeatures)
        }
        Write-Host ("Running: cargo {0}" -f ($cargoArgs -join " "))
        & cargo @cargoArgs
        if ($LASTEXITCODE -ne 0) {
            throw ("cargo build failed with exit code {0}" -f $LASTEXITCODE)
        }

        $BuiltExe = Join-Path $BuildDir "release\ju.exe"
        if (-not (Test-Path -LiteralPath $BuiltExe)) {
            throw ("Expected binary not found: {0}" -f $BuiltExe)
        }

        $OutExe = Join-Path $DistDir $OutputName
        Copy-Item -LiteralPath $BuiltExe -Destination $OutExe -Force
        foreach ($Path in $CudaResources.Keys) {
            Copy-Item -LiteralPath $Path -Destination (Join-Path $DistDir $CudaResources[$Path]) -Force
        }
        $Item = Get-Item -LiteralPath $OutExe
        $SizeMb = [Math]::Round($Item.Length / 1MB, 2)
        Write-Host ""
        Write-Host "SUCCESS: Portable standalone binary created."
        Write-Host ("  Path: {0}" -f $Item.FullName)
        Write-Host ("  Size: {0} MB ({1} bytes)" -f $SizeMb, $Item.Length)
    }
    elseif ($Target -eq "installer") {
        $CargoTauri = Get-Command "cargo-tauri" -ErrorAction SilentlyContinue
        $NpxCmd = Get-Command "npx" -ErrorAction SilentlyContinue
        $BundleArgs = @()
        if ($CudaResources.Count -gt 0) {
            New-Item -ItemType Directory -Path $BuildDir -Force | Out-Null
            $CudaConfig = Join-Path $BuildDir "tauri.cuda-resources.json"
            $Json = @{ bundle = @{ resources = $CudaResources } } | ConvertTo-Json -Depth 5
            [IO.File]::WriteAllText($CudaConfig, $Json, [Text.UTF8Encoding]::new($false))
            $BundleArgs = @("--config", $CudaConfig)
        }

        if ($null -ne $CargoTauri) {
            $tauriArgs = @("tauri", "build", "--bundles", "nsis") + $BundleArgs
            if ($EffectiveFeatures -ne "") {
                $tauriArgs += @("--features", $EffectiveFeatures)
            }
            Write-Host ("Running: cargo {0}" -f ($tauriArgs -join " "))
            & cargo @tauriArgs
            if ($LASTEXITCODE -ne 0) {
                throw ("cargo tauri build failed with exit code {0}" -f $LASTEXITCODE)
            }
        }
        elseif ($null -ne $NpxCmd) {
            $npxArgs = @("--yes", "@tauri-apps/cli@2.13.0", "build", "--bundles", "nsis") + $BundleArgs
            if ($EffectiveFeatures -ne "") {
                $npxArgs += @("--features", $EffectiveFeatures)
            }
            Write-Host ("Running: npx {0}" -f ($npxArgs -join " "))
            & npx @npxArgs
            if ($LASTEXITCODE -ne 0) {
                throw ("npx @tauri-apps/cli@2.13.0 build failed with exit code {0}" -f $LASTEXITCODE)
            }
        }
        else {
            Write-Host ""
            Write-Host "ERROR: Neither 'cargo-tauri' nor 'npx' was found in PATH."
            Write-Host "Install one of the following and try again:"
            Write-Host "  1) cargo install tauri-cli --version =2.13.0 --locked"
            Write-Host "  2) Node.js (provides npx for @tauri-apps/cli@2.13.0)"
            throw "Missing Tauri CLI."
        }

        $NsisDir = Join-Path $BuildDir "release\bundle\nsis"
        if (-not (Test-Path -LiteralPath $NsisDir)) {
            throw ("NSIS output directory not found: {0}" -f $NsisDir)
        }

        $Installers = @(Get-ChildItem -LiteralPath $NsisDir -Filter "*.exe")
        if ($Installers.Count -eq 0) {
            throw ("No NSIS installer (.exe) found in {0}" -f $NsisDir)
        }

        Write-Host ""
        Write-Host "SUCCESS: Windows NSIS installer created."
        foreach ($SetupFile in $Installers) {
            $DestPath = Join-Path $DistDir $SetupFile.Name
            Copy-Item -LiteralPath $SetupFile.FullName -Destination $DestPath -Force
            $Copied = Get-Item -LiteralPath $DestPath
            $SizeMb = [Math]::Round($Copied.Length / 1MB, 2)
            Write-Host ("  Path: {0}" -f $Copied.FullName)
            Write-Host ("  Size: {0} MB ({1} bytes)" -f $SizeMb, $Copied.Length)
        }
    }
}
catch {
    Write-Host ""
    Write-Host ("BUILD FAILED: {0}" -f $_.Exception.Message)
    $ExitCode = 1
}
finally {
    Pop-Location
}

exit $ExitCode
