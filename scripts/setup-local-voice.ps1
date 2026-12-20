[CmdletBinding()]
param(
  [switch]$AcceptDownloads,
  [ValidateSet('turbo', 'small', 'base')]
  [string]$WhisperModel = 'turbo',
  [switch]$WithLocalVlm,
  [switch]$CheckOnly,
  [switch]$DryRun,
  [string]$RuntimeDir
)

$ErrorActionPreference = 'Stop'
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12

if ([string]::IsNullOrWhiteSpace($RuntimeDir)) {
  $runtimeDir = Join-Path $HOME '.config\deskdive\runtime'
} else {
  $runtimeDir = [IO.Path]::GetFullPath($RuntimeDir)
}
$whisperReleaseUrl = 'https://api.github.com/repos/ggml-org/whisper.cpp/releases/tags/b5907'
$whisperZipSha256 = 'ecca07b277d943e9b9f4712856a144b857271a6b333104e511e1988e80db582b'
$whisperModelBaseUrl = 'https://huggingface.co/ggerganov/whisper.cpp/resolve/main'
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

function Get-WhisperAsset {
  $release = Invoke-RestMethod -Uri $whisperReleaseUrl -TimeoutSec 30
  $asset = @($release.assets | Where-Object { $_.name -eq 'whisper-bin-x64.zip' } | Select-Object -First 1)
  if ($asset.Count -eq 0) { throw 'A release b5907 does not contain whisper-bin-x64.zip.' }
  $resolved = $asset[0]
  if ($resolved.browser_download_url -notlike 'https://github.com/ggml-org/whisper.cpp/releases/download/b5907/*') {
    throw 'GitHub returned an unexpected whisper binary URL.'
  }
  if ($resolved.digest -and $resolved.digest -ne "sha256:$whisperZipSha256") {
    throw 'The published whisper b5907 archive digest does not match the pinned SHA-256.'
  }
  return $resolved
}

function Get-LatestLlamaAsset([ValidateSet('vulkan', 'cpu')][string]$Backend) {
  $uri = 'https://api.github.com/repos/ggml-org/llama.cpp/releases?per_page=100'
  $releases = Invoke-RestMethod -Uri $uri -TimeoutSec 30
  $suffix = "bin-win-$Backend-x64.zip"
  $candidates = @(
    foreach ($release in $releases) {
      foreach ($asset in $release.assets) {
        if ($asset.name.EndsWith($suffix, [StringComparison]::OrdinalIgnoreCase)) {
          [pscustomobject]@{ Release = $release; Asset = $asset }
        }
      }
    }
  )
  $candidate = $candidates | Sort-Object { [datetime]$_.Release.published_at } -Descending | Select-Object -First 1
  if (-not $candidate) { return $null }
  if (-not $candidate.Asset.digest -or $candidate.Asset.digest -notmatch '^sha256:[0-9a-fA-F]{64}$') {
    throw "The latest llama.cpp $Backend release has no published SHA-256 digest."
  }
  if ($candidate.Asset.browser_download_url -notlike 'https://github.com/ggml-org/llama.cpp/releases/download/*') {
    throw 'GitHub returned an unexpected llama.cpp binary URL.'
  }
  return [pscustomobject]@{
    Tag = $candidate.Release.tag_name
    Asset = $candidate.Asset
    Sha256 = $candidate.Asset.digest.Substring(7).ToLowerInvariant()
  }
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
  New-Item -ItemType Directory -Path $parent -Force | Out-Null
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
  New-Item -ItemType Directory -Path $runtimeDir -Force | Out-Null
  $archivePath = Join-Path $runtimeDir $ArchiveName
  Save-VerifiedDownload $Url $archivePath $ArchiveSha256
  $stageDir = Join-Path $runtimeDir ('.extract-' + [guid]::NewGuid().ToString('N'))
  try {
    Expand-Archive -LiteralPath $archivePath -DestinationPath $stageDir -Force
    $sourceExe = Get-ChildItem -LiteralPath $stageDir -Filter $ExecutableName -File -Recurse | Select-Object -First 1
    if (-not $sourceExe -or $sourceExe.Length -le 0) { throw "Archive does not contain a non-empty $ExecutableName." }
    New-Item -ItemType Directory -Path $InstallDir -Force | Out-Null
    $sourceDir = Split-Path -Parent $sourceExe.FullName
    foreach ($item in Get-ChildItem -LiteralPath $sourceDir -Force) {
      Copy-Item -LiteralPath $item.FullName -Destination $InstallDir -Recurse -Force
    }
    $installedExe = Join-Path $InstallDir $ExecutableName
    if (-not (Test-Path -LiteralPath $installedExe -PathType Leaf) -or (Get-Item -LiteralPath $installedExe).Length -le 0) {
      throw "Could not install $ExecutableName beside its required runtime files."
    }
    $binaryHash = (Get-FileHash -LiteralPath $installedExe -Algorithm SHA256).Hash.ToLowerInvariant()
    Write-Output "Verified archive and extracted binary SHA-256: $binaryHash  $installedExe"
  } finally {
    Remove-Item -LiteralPath $stageDir -Recurse -Force -ErrorAction SilentlyContinue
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

$whisperAsset = Get-WhisperAsset
$selectedWhisper = $whisperModels[$WhisperModel]
$whisperModelUrl = "$whisperModelBaseUrl/$($selectedWhisper.Name)?download=true"
$whisperExePath = Join-Path $runtimeDir 'whisper\whisper-server.exe'
$whisperModelPath = Join-Path $runtimeDir "models\$($selectedWhisper.Name)"
$plans = @(
  [pscustomobject]@{ Name = 'whisper-server.zip'; Url = $whisperAsset.browser_download_url; Bytes = [long]$whisperAsset.size; Destination = $whisperExePath; Hash = $whisperZipSha256; Kind = 'zip-binary' },
  [pscustomobject]@{ Name = $selectedWhisper.Name; Url = $whisperModelUrl; Bytes = [long]$selectedWhisper.Bytes; Destination = $whisperModelPath; Hash = $selectedWhisper.Sha256; Kind = 'model' }
)

if ($WithLocalVlm) {
  $llamaAsset = Get-LatestLlamaAsset 'vulkan'
  if (-not $llamaAsset) {
    if ($CheckOnly -or $DryRun) {
      Write-Output 'No recent llama.cpp Vulkan x64 archive was found; execution would ask whether to use CPU or an existing Ollama server.'
    } else {
      $cpuAnswer = Read-Host 'Não achei um binário Vulkan recente. Instalar a versão CPU? (S/N)'
      if ($cpuAnswer -match '^(s|sim|y|yes)$') {
        $llamaAsset = Get-LatestLlamaAsset 'cpu'
        if (-not $llamaAsset) { throw 'No llama.cpp CPU x64 release archive was found.' }
      } else {
        Write-Output 'Use um Ollama já instalado em 127.0.0.1:11434 e execute configure-lowfly.ps1 -Preset local-rx580 -LocalBackend ollama.'
        $WithLocalVlm = $false
      }
    }
  }
  if ($llamaAsset) {
    $llamaExePath = Join-Path $runtimeDir 'llama\llama-server.exe'
    $llamaZipName = [IO.Path]::GetFileName($llamaAsset.Asset.name)
    $plans += [pscustomobject]@{ Name = "llama.cpp $($llamaAsset.Tag) $($llamaAsset.Asset.name)"; Url = $llamaAsset.Asset.browser_download_url; Bytes = [long]$llamaAsset.Asset.size; Destination = $llamaExePath; Hash = $llamaAsset.Sha256; Kind = 'zip-binary'; ArchiveName = $llamaZipName }
    $vlmBase = 'https://huggingface.co/Qwen/Qwen3-VL-2B-Instruct-GGUF/resolve/main'
    $plans += [pscustomobject]@{ Name = 'Qwen3VL-2B-Instruct-Q4_K_M.gguf'; Url = "$vlmBase/Qwen3VL-2B-Instruct-Q4_K_M.gguf?download=true"; Bytes = [long]1107409952; Destination = (Join-Path $runtimeDir 'llama\models\Qwen3VL-2B-Instruct-Q4_K_M.gguf'); Hash = '089d75c52f4b7ffc56ba998ffc50aae89fcafc755f9e7208aacca281dca6c2ae'; Kind = 'model' }
    $plans += [pscustomobject]@{ Name = 'mmproj-Qwen3VL-2B-Instruct-F16.gguf'; Url = "$vlmBase/mmproj-Qwen3VL-2B-Instruct-F16.gguf?download=true"; Bytes = [long]819394848; Destination = (Join-Path $runtimeDir 'llama\models\mmproj-Qwen3VL-2B-Instruct-F16.gguf'); Hash = 'c3d5afbef5287953acd57b4043d2269456e5761a4eaccb3b71b062996970aea5'; Kind = 'model' }
  }
}

Write-Output "Runtime directory: $runtimeDir"
Write-Output "Whisper model: $WhisperModel ($($selectedWhisper.Name))"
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
    $state = Get-FileState $plan.Destination $plan.Hash
    if ($state -notlike 'installed*') { $missingBytes += $plan.Bytes }
  }
  Write-Output ("{0}: {1}; {2}; SHA-256 {3}" -f $plan.Name, $plan.Url, (Format-Bytes $plan.Bytes), $plan.Hash)
  Write-Output ("  Status: {0}" -f $state)
}
$recommendedBytes = $missingBytes + 256MB
if ($WithLocalVlm) { $recommendedBytes += 512MB }
Write-Output ("Estimated download bytes missing: {0}" -f (Format-Bytes $missingBytes))
Write-Output ("Recommended free disk space (download + extraction headroom): {0}" -f (Format-Bytes $recommendedBytes))

if ($CheckOnly -or $DryRun) { return }

$needsDownloads = @($plans | Where-Object {
  if ($_.Kind -eq 'zip-binary') {
    $installDir = Split-Path -Parent $_.Destination
    $exe = Join-Path $installDir ([IO.Path]::GetFileName($_.Destination))
    (Get-FileState $exe $null) -notlike 'installed*'
  } else {
    (Get-FileState $_.Destination $_.Hash) -notlike 'installed*'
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
    Install-Model $plan.Url $plan.Hash $plan.Destination
  }
}

Write-Output 'Provisionamento local concluído. Os arquivos baixados passaram por verificação SHA-256.'
