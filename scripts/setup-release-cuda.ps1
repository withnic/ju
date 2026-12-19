$ErrorActionPreference = "Stop"

$root = Join-Path $env:RUNNER_TEMP "ju-cuda-12.8.1"
$toolkit = Join-Path $root "toolkit"
$runtime = Join-Path $root "runtime"
New-Item -ItemType Directory -Force -Path $toolkit, $runtime | Out-Null

# Pinned NVIDIA CUDA 12.8.1 redistributable archives for Windows x64.
$packages = @(
    @{ Component = "cuda_nvcc"; Version = "12.8.93"; Hash = "9fdc70b4271ed9aad4d64cd7076a7d96ec36512d074b9995fe638de669197391" },
    @{ Component = "cuda_cudart"; Version = "12.8.90"; Hash = "4a39058fd8519444a81cfc7ae055d136f48d1a31ffa41ae255b35b2edd61e13b" },
    @{ Component = "cuda_cccl"; Version = "12.8.90"; Hash = "bd8548fa1ae82f92910bebc3079e14bd58c5a92aa64596d46bd610a478cb39d7" },
    @{ Component = "libcublas"; Version = "12.8.4.1"; Hash = "57a470112cec7e112c95253dde8b3c7184d795dbd92b0bde77a4cb7f8c94c8aa" }
)
foreach ($package in $packages) {
    $component = $package.Component
    $name = "$component-windows-x86_64-$($package.Version)-archive"
    $archive = Join-Path $root "$name.zip"
    $url = "https://developer.download.nvidia.com/compute/cuda/redist/$component/windows-x86_64/$name.zip"
    & curl.exe --fail --silent --show-error --location --retry 3 $url --output $archive
    if ($LASTEXITCODE -ne 0 -or (Get-FileHash -LiteralPath $archive).Hash -ine $package.Hash) {
        throw "Could not download or verify $name"
    }

    & tar.exe -xf $archive -C $toolkit --strip-components 1
    if ($LASTEXITCODE -ne 0) { throw "Could not extract $name" }
    if ($component -in @("cuda_cudart", "libcublas")) {
        Copy-Item -LiteralPath (Join-Path $toolkit "LICENSE") -Destination (Join-Path $runtime "$component-LICENSE.txt")
    }
    Remove-Item -LiteralPath $archive
}

foreach ($dll in @("cudart64_12.dll", "cublas64_12.dll", "cublasLt64_12.dll")) {
    Copy-Item -LiteralPath (Join-Path $toolkit "bin/$dll") -Destination $runtime
}

"CUDA_PATH=$toolkit" >> $env:GITHUB_ENV
"JU_CUDA_RUNTIME_DIR=$runtime" >> $env:GITHUB_ENV
(Join-Path $toolkit "bin") >> $env:GITHUB_PATH
& (Join-Path $toolkit "bin/nvcc.exe") --version
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
