[CmdletBinding()]
param(
  [switch]$AcceptDownloads,
  [ValidateSet('turbo', 'small', 'base')]
  [string]$WhisperModel = 'turbo',
  [switch]$WithLocalVlm,
  [switch]$WithDecisionRuntime,
  [switch]$DecisionOnly,
  [string]$DecisionCache,
  [switch]$CheckOnly,
  [switch]$DryRun,
  [string]$RuntimeDir
)

$ErrorActionPreference = 'Stop'
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12

. (Join-Path $PSScriptRoot 'local-voice-runtime.ps1')
$runtimeDir = Get-LowFlyRuntimeDir $RuntimeDir
if ($DecisionOnly -and $WithLocalVlm) { throw '-DecisionOnly and -WithLocalVlm are incompatible.' }
$whisperZipSha256 = 'ecca07b277d943e9b9f4712856a144b857271a6b333104e511e1988e80db582b'
$whisperModelBaseUrl = 'https://huggingface.co/ggerganov/whisper.cpp/resolve/5359861c739e955e79d9a303bcbc70fb988958b1'
$whisperModels = @{
  turbo = @{ Name = 'ggml-large-v3-turbo-q5_0.bin'; Bytes = 574041195; Sha256 = '394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2' }
  small = @{ Name = 'ggml-small-q5_1.bin'; Bytes = 190085487; Sha256 = 'ae85e4a935d7a567bd102fe55afc16bb595bdb618e11b2fc7591bc08120411bb' }
  base  = @{ Name = 'ggml-base-q5_1.bin'; Bytes = 59707625; Sha256 = '422f1ae452ade6f30a004d7e5c6a43195e4433bc370bf23fac9cc591f01a8898' }
}

function Format-Bytes([long]$Bytes) {
  if ($Bytes -ge 1GB) { return ('{0:N2} GiB' -f ($Bytes / 1GB)) }
  if ($Bytes -ge 1MB) { return ('{0:N1} MiB' -f ($Bytes / 1MB)) }
  return ('{0:N1} KiB' -f ($Bytes / 1KB))
}

function Get-FileState([string]$Path, [string]$ExpectedSha256) {
  if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) { return 'missing' }
  $file = Get-Item -LiteralPath $Path
  if ($file.Length -le 0) { return 'empty' }
  $sha = (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant()
  if ($ExpectedSha256 -and $sha -ne $ExpectedSha256) { return "SHA-256 mismatch ($sha)" }
  return "installed ($((Format-Bytes $file.Length)); SHA-256 $sha)"
}

function Save-VerifiedDownload([string]$Url, [string]$Path, [string]$ExpectedSha256) {
  $parent = Split-Path -Parent $Path
  [IO.Directory]::CreateDirectory($parent) | Out-Null
  $partial = "$Path.partial"
  Remove-Item -LiteralPath $partial -Force -ErrorAction SilentlyContinue
  $curl = Get-Command 'curl.exe' -ErrorAction SilentlyContinue
  if ($curl) {
    & $curl.Source '-fL' '--connect-timeout' '15' '--max-time' '3600' '--retry' '2' '--retry-delay' '2' '-o' $partial $Url
    if ($LASTEXITCODE -ne 0) {
      Remove-Item -LiteralPath $partial -Force -ErrorAction SilentlyContinue
      throw "Download failed with curl exit code $LASTEXITCODE."
    }
  } else {
    Invoke-WebRequest -Uri $Url -OutFile $partial -UseBasicParsing -TimeoutSec 3600
  }
  if (-not (Test-Path -LiteralPath $partial -PathType Leaf) -or (Get-Item -LiteralPath $partial).Length -le 0) {
    Remove-Item -LiteralPath $partial -Force -ErrorAction SilentlyContinue
    throw 'The downloaded file is empty.'
  }
  $actual = (Get-FileHash -LiteralPath $partial -Algorithm SHA256).Hash.ToLowerInvariant()
  if ($actual -ne $ExpectedSha256) {
    Remove-Item -LiteralPath $partial -Force -ErrorAction SilentlyContinue
    throw "SHA-256 verification failed for $([IO.Path]::GetFileName($Path))."
  }
  Move-Item -LiteralPath $partial -Destination $Path -Force
  Write-Output "Verified SHA-256: $actual  $Path"
}

function Install-ReleaseBinary([string]$Url, [string]$ArchiveSha256, [string]$ArchiveName, [string]$InstallDir, [string]$ExecutableName) {
  $exePath = Join-Path $InstallDir $ExecutableName
  if ((Get-FileState $exePath $null) -like 'installed*') {
    Write-Output "Keeping existing binary: $exePath"
    return
  }
  [IO.Directory]::CreateDirectory($runtimeDir) | Out-Null
  $archivePath = Join-Path $runtimeDir $ArchiveName
  Save-VerifiedDownload $Url $archivePath $ArchiveSha256
  $stageDir = Join-Path $runtimeDir ('.extract-' + [guid]::NewGuid().ToString('N'))
  try {
    Expand-Archive -LiteralPath $archivePath -DestinationPath $stageDir -Force
    $sourceExe = Get-ChildItem -LiteralPath $stageDir -Filter $ExecutableName -File -Recurse | Select-Object -First 1
    if (-not $sourceExe -or $sourceExe.Length -le 0) { throw "Archive does not contain a non-empty $ExecutableName." }
    [IO.Directory]::CreateDirectory($InstallDir) | Out-Null
    $sourceDir = Split-Path -Parent $sourceExe.FullName
    # The executable goes last: its presence is what the next run takes as installed.
    foreach ($item in Get-ChildItem -LiteralPath $sourceDir -Force | Sort-Object { $_.Name -eq $ExecutableName }) {
      Copy-Item -LiteralPath $item.FullName -Destination $InstallDir -Recurse -Force
    }
    $installedExe = Join-Path $InstallDir $ExecutableName
    if (-not (Test-Path -LiteralPath $installedExe -PathType Leaf) -or (Get-Item -LiteralPath $installedExe).Length -le 0) {
      throw "Could not install $ExecutableName beside its required runtime files."
    }
    $binaryHash = (Get-FileHash -LiteralPath $installedExe -Algorithm SHA256).Hash.ToLowerInvariant()
    Write-Output "Verified archive and extracted binary SHA-256: $binaryHash  $installedExe"
  } finally {
    if (Test-Path -LiteralPath $stageDir -PathType Container) {
      $actual = (Resolve-Path -LiteralPath $stageDir).ProviderPath
      $root = (Resolve-Path -LiteralPath $runtimeDir).ProviderPath.TrimEnd('\')
      if ([IO.Path]::GetDirectoryName($actual) -eq $root -and [IO.Path]::GetFileName($actual) -match '^\.extract-[a-f0-9]{32}$') {
        Remove-Item -LiteralPath $actual -Recurse -Force -ErrorAction SilentlyContinue
      }
    }
    Remove-Item -LiteralPath $archivePath -Force -ErrorAction SilentlyContinue
  }
}

function Install-Model([string]$Url, [string]$Sha256, [string]$Path) {
  if ((Get-FileState $Path $Sha256) -like 'installed*') {
    Write-Output "Keeping verified model: $Path"
    return
  }
  Save-VerifiedDownload $Url $Path $Sha256
}

function Install-DecisionAsset($Plan) {
  $dir = Split-Path -Parent $Plan.Destination
  if (Test-Path -LiteralPath $Plan.Destination) {
    throw "Different file already present at $($Plan.Destination). Keep a backup and move it before installing."
  }
  [IO.Directory]::CreateDirectory($dir) | Out-Null
  $stage = Join-Path $dir ('.staging-' + [guid]::NewGuid().ToString('N'))
  $asset = $stage + '.download'
  try {
    if ($DecisionCache) {
      $source = [IO.Path]::Combine($PWD.ProviderPath, $DecisionCache, $Plan.Name)
      if ((Get-FileState $source $Plan.Hash) -notlike 'installed*') { throw "Missing or invalid cached asset: $source" }
      [IO.File]::Copy($source, $asset)
    } else {
      Save-VerifiedDownload $Plan.Url $asset $Plan.Hash
    }
    if ((Get-FileState $asset $Plan.Hash) -notlike 'installed*') { throw 'Invalid decision asset.' }
    if ($Plan.Entry) {
      Add-Type -AssemblyName System.IO.Compression.FileSystem
      $zip = [IO.Compression.ZipFile]::OpenRead($asset)
      try {
        $entry = $zip.GetEntry($Plan.Entry)
        if (-not $entry -or $entry.Length -ne 12418080) { throw 'Invalid ONNX runtime entry.' }
        [IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $stage)
      } finally { $zip.Dispose() }
    } else {
      [IO.File]::Move($asset, $stage)
    }
    if ((Get-FileState $stage $Plan.InstalledHash) -notlike 'installed*') { throw 'Invalid extracted decision asset.' }
    [IO.File]::Move($stage, $Plan.Destination)
    Write-Output "Verified $($Plan.Destination)"
  } finally {
    foreach ($temporary in @($asset, $stage, "$asset.partial")) {
      Remove-Item -LiteralPath $temporary -Force -ErrorAction SilentlyContinue
    }
  }
}

$plans = @()
if (-not $DecisionOnly) {
  $selectedWhisper = $whisperModels[$WhisperModel]
  $whisperModelUrl = "$whisperModelBaseUrl/$($selectedWhisper.Name)?download=true"
  $whisperExePath = Join-Path $runtimeDir 'whisper\whisper-server.exe'
  $whisperModelPath = Join-Path $runtimeDir "models\$($selectedWhisper.Name)"
  $plans += [pscustomobject]@{ Name = 'whisper-server.zip'; Url = 'https://github.com/ggml-org/whisper.cpp/releases/download/b5907/whisper-bin-x64.zip'; Bytes = 9168428; Destination = $whisperExePath; Hash = $whisperZipSha256; Kind = 'zip-binary' }
  $plans += [pscustomobject]@{ Name = $selectedWhisper.Name; Url = $whisperModelUrl; Bytes = [long]$selectedWhisper.Bytes; Destination = $whisperModelPath; Hash = $selectedWhisper.Sha256; Kind = 'model' }
}
if ($WithDecisionRuntime -or $DecisionOnly) {
  $modelHash = '2bb026316b14a660486a75b1733cd3fbab8c2fd0314dc9af7be49f8cca967e4f'
  $plans += [pscustomobject]@{
    Name = 'smart-turn-v3.2-cpu.onnx'; Kind = 'decision'; Bytes = 8679182
    Url = 'https://huggingface.co/pipecat-ai/smart-turn-v3/resolve/f766f81d3cfdf7737ac64aad813d91bbfd56bf93/smart-turn-v3.2-cpu.onnx'
    Hash = $modelHash; InstalledHash = $modelHash
    Destination = Join-Path $runtimeDir 'decide\smart-turn-v3.2-cpu.onnx'
  }
  $plans += [pscustomobject]@{
    Name = 'onnxruntime-win-x64-1.22.0.zip'; Kind = 'decision'; Bytes = 72368545
    Url = 'https://github.com/microsoft/onnxruntime/releases/download/v1.22.0/onnxruntime-win-x64-1.22.0.zip'
    Hash = '174c616efc0271194488642a72f1a514e01487da4dfe84c49296d66e40ebe0da'
    InstalledHash = '579b636403983254346a5c1d80bd28f1519cd1e284cd204f8d4ff41f8d711559'
    Entry = 'onnxruntime-win-x64-1.22.0/lib/onnxruntime.dll'
    Destination = Join-Path $runtimeDir 'decide\onnxruntime.dll'
  }
}

if ($WithLocalVlm) {
  # Without a Vulkan graphics card this build runs on the CPU, so one archive serves every computer.
  $llamaZipName = 'llama-b13894-bin-win-vulkan-x64.zip'
  $plans += [pscustomobject]@{ Name = $llamaZipName; Url = "https://github.com/ggml-org/llama.cpp/releases/download/b13894/$llamaZipName"; Bytes = 31272702; Destination = (Join-Path $runtimeDir 'llama\llama-server.exe'); Hash = '2fb3a145d030fb7e630fbbe254ce4ee6ca76f0dc0eb033b3008355149b010163'; Kind = 'zip-binary'; ArchiveName = $llamaZipName }
  $vlmBase = 'https://huggingface.co/Qwen/Qwen3-VL-2B-Instruct-GGUF/resolve/52d6c8ffea26cc873ac5ad116f8631268d7eb503'
  $plans += [pscustomobject]@{ Name = 'Qwen3VL-2B-Instruct-Q4_K_M.gguf'; Url = "$vlmBase/Qwen3VL-2B-Instruct-Q4_K_M.gguf?download=true"; Bytes = [long]1107409952; Destination = (Join-Path $runtimeDir 'llama\models\Qwen3VL-2B-Instruct-Q4_K_M.gguf'); Hash = '089d75c52f4b7ffc56ba998ffc50aae89fcafc755f9e7208aacca281dca6c2ae'; Kind = 'model' }
  $plans += [pscustomobject]@{ Name = 'mmproj-Qwen3VL-2B-Instruct-F16.gguf'; Url = "$vlmBase/mmproj-Qwen3VL-2B-Instruct-F16.gguf?download=true"; Bytes = [long]819394848; Destination = (Join-Path $runtimeDir 'llama\models\mmproj-Qwen3VL-2B-Instruct-F16.gguf'); Hash = 'c3d5afbef5287953acd57b4043d2269456e5761a4eaccb3b71b062996970aea5'; Kind = 'model' }
}

Write-Output "Runtime directory: $runtimeDir"
if (-not $DecisionOnly) { Write-Output "Whisper model: $WhisperModel ($($selectedWhisper.Name))" }
$missingBytes = [long]0
foreach ($plan in $plans) {
  if ($plan.Kind -eq 'zip-binary') {
    $archiveName = $plan.ArchiveName
    if (-not $archiveName) { $archiveName = 'whisper-bin-x64.zip' }
    $binaryDir = Split-Path -Parent $plan.Destination
    $installedBinary = Join-Path $binaryDir ([IO.Path]::GetFileName($plan.Destination))
    $state = Get-FileState $installedBinary $null
    if ($state -notlike 'installed*') { $missingBytes += $plan.Bytes }
  } else {
    $expected = if ($plan.Kind -eq 'decision') { $plan.InstalledHash } else { $plan.Hash }
    $state = Get-FileState $plan.Destination $expected
    if ($state -notlike 'installed*') { $missingBytes += $plan.Bytes }
  }
  Write-Output ("{0}: {1}; {2}; SHA-256 {3}" -f $plan.Name, $plan.Url, (Format-Bytes $plan.Bytes), $plan.Hash)
  Write-Output ("  Status: {0}" -f $state)
}
$recommendedBytes = $missingBytes + 256MB
if ($WithLocalVlm) { $recommendedBytes += 512MB }
Write-Output ("Estimated download bytes missing: {0}" -f (Format-Bytes $missingBytes))
Write-Output ("Recommended free disk space (download + extraction headroom): {0}" -f (Format-Bytes $recommendedBytes))

$missingDlls = @('msvcp140.dll', 'msvcp140_1.dll', 'vcruntime140_1.dll', 'vcomp140.dll' | Where-Object { -not (Test-Path -LiteralPath (Join-Path $env:SystemRoot "System32\$_")) })
if ($missingDlls.Count -gt 0) {
  Write-Warning "Falta o Microsoft Visual C++ Redistributable x64 ($($missingDlls -join ', ')); sem ele o runtime local não abre. Instale: https://aka.ms/vs/17/release/vc_redist.x64.exe"
}

if ($CheckOnly -or $DryRun) { return }

$needsDownloads = @($plans | Where-Object {
  if ($_.Kind -eq 'zip-binary') {
    $installDir = Split-Path -Parent $_.Destination
    $exe = Join-Path $installDir ([IO.Path]::GetFileName($_.Destination))
    (Get-FileState $exe $null) -notlike 'installed*'
  } else {
    $expected = if ($_.Kind -eq 'decision') { $_.InstalledHash } else { $_.Hash }
    (Get-FileState $_.Destination $expected) -notlike 'installed*'
  }
})
if ($needsDownloads.Count -eq 0) {
  Write-Output 'Todos os arquivos selecionados já estão instalados e verificados.'
  return
}
if (-not $AcceptDownloads) {
  $answer = Read-Host 'Baixar os arquivos listados agora? (S/N)'
  if ($answer -notmatch '^(s|sim|y|yes)$') {
    Write-Output 'Downloads cancelados; nenhum arquivo foi alterado.'
    return
  }
}

foreach ($plan in $needsDownloads) {
  if ($plan.Kind -eq 'zip-binary') {
    $archiveName = $plan.ArchiveName
    if (-not $archiveName) { $archiveName = 'whisper-bin-x64.zip' }
    $installDir = Split-Path -Parent $plan.Destination
    Install-ReleaseBinary $plan.Url $plan.Hash $archiveName $installDir ([IO.Path]::GetFileName($plan.Destination))
  } else {
    if ($plan.Kind -eq 'decision') { Install-DecisionAsset $plan }
    else { Install-Model $plan.Url $plan.Hash $plan.Destination }
  }
}

Write-Output 'Provisionamento local concluído. Os arquivos baixados passaram por verificação SHA-256.'
