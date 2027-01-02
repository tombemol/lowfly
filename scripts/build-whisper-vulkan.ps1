# Build a complete, isolated whisper.cpp backend. Never combine llama.cpp and whisper.cpp DLLs.
[CmdletBinding()]
param(
  [string]$RuntimeDir,
  [string]$VulkanSdk = $env:VULKAN_SDK,
  [string]$SourceArchive,
  [switch]$AcceptDownloads,
  [switch]$DryRun,
  [ValidateRange(1,16)][int]$Jobs = 4
)

$ErrorActionPreference = 'Stop'
[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
. (Join-Path $PSScriptRoot 'local-voice-runtime.ps1')
$root = Get-LowFlyRuntimeDir $RuntimeDir
$destination = Join-Path $root 'whisper-vulkan'
$commit = '5eaee0cc9024eb9e9a99469199920c8b7f5cb9ec' # b5907
$sha = '57b04e08778680fc59979126ec9159d90e6771f918296a7dd6019f7156463529'
$url = "https://codeload.github.com/ggml-org/whisper.cpp/zip/$commit"
Write-Output "Source $url (SHA-256 $sha)"
Write-Output "Destination $destination"
if ($DryRun) { return }
if ((Get-LowFlyWhisperServer $root 'auto') -like '*\whisper-vulkan\*') {
  Write-Output "Already built. Delete $destination to rebuild."
  return
}
if (Test-Path -LiteralPath $destination) { throw "Incomplete backend in $destination. Delete that folder and run again." }
if (-not $SourceArchive -and -not $AcceptDownloads) { throw 'Use -SourceArchive with a pinned ZIP or opt in with -AcceptDownloads.' }
if (-not $VulkanSdk -or -not (Test-Path -LiteralPath (Join-Path $VulkanSdk 'Bin\glslc.exe') -PathType Leaf)) {
  throw 'The Vulkan SDK for Windows x64 is required. Set VULKAN_SDK or use -VulkanSdk.'
}
$previousSdk = $env:VULKAN_SDK
$previousPath = $env:PATH
# Short: under a user name of 11 letters or more, the source tree would pass the 260 characters Windows accepts.
$work = Join-Path ([IO.Path]::GetTempPath()) ('lf-' + [guid]::NewGuid().ToString('N').Substring(0, 8))
$stage = Join-Path $root ('.whisper-build-' + [guid]::NewGuid().ToString('N'))
function Remove-LowFlyBuildDirectory([string]$Path, [string]$Parent, [string]$Pattern) {
  if (-not (Test-Path -LiteralPath $Path -PathType Container)) { return }
  $resolved = (Resolve-Path -LiteralPath $Path).ProviderPath
  $expected = (Resolve-Path -LiteralPath $Parent).ProviderPath.TrimEnd('\')
  if ([IO.Path]::GetDirectoryName($resolved) -ne $expected -or [IO.Path]::GetFileName($resolved) -notmatch $Pattern) {
    throw "Refusing to remove unexpected build path: $resolved"
  }
  Remove-Item -LiteralPath $resolved -Recurse -Force
}

try {
  $env:VULKAN_SDK = (Resolve-Path -LiteralPath $VulkanSdk).ProviderPath
  if (-not (Get-Command 'cl.exe' -ErrorAction SilentlyContinue)) {
    $vswhere = Join-Path ([Environment]::GetFolderPath('ProgramFilesX86')) 'Microsoft Visual Studio\Installer\vswhere.exe'
    $vs = if (Test-Path -LiteralPath $vswhere) { & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath }
    if (-not $vs) { throw 'Install Visual Studio C++ x64 build tools, CMake and Ninja.' }
    Import-Module "$vs\Common7\Tools\Microsoft.VisualStudio.DevShell.dll"
    Enter-VsDevShell -VsInstallPath $vs -SkipAutomaticLocation -DevCmdArguments '-arch=x64 -host_arch=x64 -no_logo'
    $env:PATH = "$vs\Common7\IDE\CommonExtensions\Microsoft\CMake\CMake\bin;$vs\Common7\IDE\CommonExtensions\Microsoft\CMake\Ninja;$env:PATH"
  }
  $env:PATH = "$env:VULKAN_SDK\Bin;$env:PATH"
  Get-Command cmake.exe, ninja.exe, cl.exe -ErrorAction Stop | Out-Null
  [IO.Directory]::CreateDirectory($work) | Out-Null
  $zip = Join-Path $work 'whisper-src.zip'
  if ($SourceArchive) {
    Copy-Item -LiteralPath $SourceArchive -Destination $zip
  } else {
    Invoke-WebRequest -Uri $url -UseBasicParsing -OutFile $zip -TimeoutSec 300
  }
  if ((Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash -ne $sha) { throw 'Whisper source archive checksum mismatch.' }
  Expand-Archive -LiteralPath $zip -DestinationPath $work
  $src = Join-Path $work "whisper.cpp-$commit"
  $build = Join-Path $work 'build'
  $flags = @('-DCMAKE_BUILD_TYPE=Release','-DGGML_VULKAN=ON','-DGGML_BACKEND_DL=ON',
    '-DBUILD_SHARED_LIBS=ON','-DGGML_NATIVE=OFF','-DWHISPER_BUILD_TESTS=OFF',
    '-DWHISPER_BUILD_SERVER=ON','-DWHISPER_BUILD_EXAMPLES=ON','-DWHISPER_SDL2=OFF','-DGGML_OPENMP=OFF')
  # Windows PowerShell 5 can promote native warnings on redirected stderr to
  # terminating errors. Check both native exit codes explicitly.
  try {
    $ErrorActionPreference = 'Continue'
    & cmake.exe -S $src -B $build -G Ninja @flags
    if ($LASTEXITCODE) { throw 'Whisper Vulkan configuration failed.' }
    & cmake.exe --build $build --target whisper-server whisper-cli ggml-vulkan ggml-cpu --parallel $Jobs
    if ($LASTEXITCODE) { throw 'Whisper Vulkan build failed.' }
  } finally { $ErrorActionPreference = 'Stop' }
  [IO.Directory]::CreateDirectory($stage) | Out-Null
  foreach ($name in @('whisper-server.exe','whisper-cli.exe','whisper.dll','ggml.dll','ggml-base.dll','ggml-cpu.dll','ggml-vulkan.dll')) {
    $built = Join-Path $build "bin\$name"
    $copy = Join-Path $stage $name
    Copy-Item -LiteralPath $built -Destination $copy
    if ((Get-FileHash -LiteralPath $copy).Hash -ne (Get-FileHash -LiteralPath $built).Hash) { throw "Copy failed: $name" }
  }
  Copy-Item -LiteralPath (Join-Path $src 'LICENSE') -Destination $stage
  if ([IO.Path]::GetDirectoryName((Resolve-Path -LiteralPath $stage).ProviderPath) -ne (Resolve-Path -LiteralPath $root).ProviderPath.TrimEnd('\')) {
    throw 'Invalid stage directory.'
  }
  [IO.Directory]::Move($stage, $destination)
  Write-Output "Installed $(Get-LowFlyWhisperServer $root 'vulkan')"
} finally {
  $env:VULKAN_SDK = $previousSdk
  $env:PATH = $previousPath
  Remove-LowFlyBuildDirectory $work ([IO.Path]::GetTempPath()) '^lf-[0-9a-f]{8}$'
  Remove-LowFlyBuildDirectory $stage $root '^\.whisper-build-[0-9a-f]{32}$'
}
