[CmdletBinding()]
param(
  [switch]$TextOnly,
  [switch]$Release,
  [string]$ConfigPath
)

$ErrorActionPreference = 'Stop'
$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$defaultRuntimeDir = Join-Path $HOME '.config\lowfly\runtime'
$legacyRuntimeDir = Join-Path $HOME '.config\deskdive\runtime'
if (-not [string]::IsNullOrWhiteSpace($env:LOWFLY_RUNTIME_DIR)) {
  $runtimeDir = [IO.Path]::GetFullPath($env:LOWFLY_RUNTIME_DIR)
} elseif (Test-Path -LiteralPath 'E:\lowfly-runtime' -PathType Container) {
  $runtimeDir = 'E:\lowfly-runtime'
} elseif (-not (Test-Path -LiteralPath $defaultRuntimeDir -PathType Container) -and (Test-Path -LiteralPath $legacyRuntimeDir -PathType Container)) {
  $runtimeDir = $legacyRuntimeDir
} else {
  $runtimeDir = $defaultRuntimeDir
}
$defaultConfigPath = Join-Path $HOME '.config\lowfly\lowfly.toml'
$legacyConfigPath = Join-Path $HOME '.config\deskdive\deskdive.toml'
if (-not $ConfigPath) {
  if (Test-Path -LiteralPath $defaultConfigPath -PathType Leaf) {
    $ConfigPath = $defaultConfigPath
  } elseif (Test-Path -LiteralPath $legacyConfigPath -PathType Leaf) {
    $ConfigPath = $legacyConfigPath
  } else {
    $ConfigPath = $defaultConfigPath
  }
}
if (-not (Test-Path -LiteralPath $ConfigPath -PathType Leaf)) {
  throw "Configuracao nao encontrada: $ConfigPath. Execute scripts\configure-lowfly.ps1 primeiro."
}

function Read-SimpleToml([string]$Path) {
  $providers = @{}
  $routes = @{}
  $section = ''
  $providerName = $null
  foreach ($line in [IO.File]::ReadAllLines($Path)) {
    if ($line -match '^\s*\[providers\.([A-Za-z0-9_-]+)\]\s*(?:#.*)?$') {
      $providerName = $matches[1]
      $section = 'provider'
      if (-not $providers.ContainsKey($providerName)) { $providers[$providerName] = @{} }
      continue
    }
    if ($line -match '^\s*\[routing\]\s*(?:#.*)?$') { $section = 'routing'; $providerName = $null; continue }
    if ($line -match '^\s*\[') { $section = ''; $providerName = $null; continue }
    if ($section -eq 'provider' -and $line -match '^\s*(kind|protocol|endpoint|model)\s*=\s*"([^"]*)"') {
      $providers[$providerName][$matches[1]] = $matches[2]
    } elseif ($section -eq 'routing' -and $line -match '^\s*(speech|brain)\s*=\s*"([^"]*)"') {
      $routes[$matches[1]] = $matches[2]
    }
  }
  return [pscustomobject]@{ Providers = $providers; Routes = $routes }
}

function Get-ProviderForRoute([hashtable]$Providers, [hashtable]$Routes, [string]$Role) {
  if (-not $Routes.ContainsKey($Role)) { return $null }
  $name = $Routes[$Role]
  if (-not $Providers.ContainsKey($name)) { return $null }
  return $Providers[$name]
}

function Test-LoopbackEndpoint([string]$Endpoint) {
  try {
    $uri = [Uri]$Endpoint
    if ($uri.Scheme -ne 'http') { return $false }
    $hostName = $uri.DnsSafeHost.ToLowerInvariant()
    if ($hostName -eq 'localhost') { return $true }
    $address = $null
    return ([Net.IPAddress]::TryParse($hostName, [ref]$address) -and [Net.IPAddress]::IsLoopback($address))
  } catch { return $false }
}

function Get-EndpointPort([string]$Endpoint, [int]$DefaultPort) {
  $uri = [Uri]$Endpoint
  if ($uri.IsDefaultPort) { return $DefaultPort }
  return $uri.Port
}

function Get-HealthUri([string]$Endpoint) {
  $uri = [Uri]$Endpoint
  return "$($uri.Scheme)://$($uri.Authority)/health"
}

function Test-Health([string]$Endpoint) {
  try {
    $response = Invoke-WebRequest -Uri (Get-HealthUri $Endpoint) -UseBasicParsing -TimeoutSec 2
    return ($response.StatusCode -ge 200 -and $response.StatusCode -lt 300)
  } catch { return $false }
}

function Test-TcpListening([string]$HostName, [int]$Port) {
  $client = New-Object Net.Sockets.TcpClient
  try {
    $result = $client.BeginConnect($HostName, $Port, $null, $null)
    if (-not $result.AsyncWaitHandle.WaitOne(300)) { return $false }
    $client.EndConnect($result)
    return $true
  } catch { return $false }
  finally { $client.Close() }
}

function Find-LowFlyBinary([string[]]$TargetDirs, [switch]$Release) {
  foreach ($name in @('lowfly.exe', 'deskdive.exe')) {
    $candidates = @()
    foreach ($targetDir in $TargetDirs) {
      if ([string]::IsNullOrWhiteSpace($targetDir)) { continue }
      foreach ($configuration in @('release', 'debug')) {
        $candidate = Join-Path (Join-Path $targetDir $configuration) $name
        if (Test-Path -LiteralPath $candidate -PathType Leaf) {
          $item = Get-Item -LiteralPath $candidate
          $candidates += [pscustomobject]@{ Path = $candidate; Configuration = $configuration; LastWriteTimeUtc = $item.LastWriteTimeUtc }
        }
      }
    }
    if ($candidates.Count -eq 0) { continue }
    if ($Release) {
      $releaseCandidate = @($candidates | Where-Object Configuration -eq 'release' | Sort-Object LastWriteTimeUtc -Descending | Select-Object -First 1)
      if ($releaseCandidate.Count -gt 0) { return $releaseCandidate[0].Path }
    }
    return (@($candidates | Sort-Object LastWriteTimeUtc -Descending | Select-Object -First 1)[0]).Path
  }
  return $null
}

function Wait-ForHealth([string]$Endpoint, [System.Diagnostics.Process]$Process, [int]$Seconds, [string]$Label) {
  for ($attempt = 0; $attempt -lt $Seconds; $attempt++) {
    if (Test-Health $Endpoint) { Write-Host "$Label respondeu em $(Get-HealthUri $Endpoint)."; return }
    if ($Process.HasExited) { throw "$Label encerrou antes de responder em /health (exit code $($Process.ExitCode))." }
    Start-Sleep -Seconds 1
  }
  throw "$Label nao respondeu em /health dentro de $Seconds segundos."
}

function Start-Worker([string]$Executable, [string[]]$Arguments, [string]$Endpoint, [int]$Port, [string]$Label, [int]$TimeoutSeconds) {
  if (Test-Health $Endpoint) {
    Write-Host "$Label ja esta respondendo; vou reutilizar o processo existente."
    return $null
  }
  if (Test-TcpListening '127.0.0.1' $Port) {
    throw "A porta $Port esta ocupada, mas /health nao respondeu. Libere a porta ou corrija o endpoint."
  }
  if (-not (Test-Path -LiteralPath $Executable -PathType Leaf)) { throw "$Label nao encontrado: $Executable" }
  $logDir = Join-Path $runtimeDir 'logs'
  New-Item -ItemType Directory -Path $logDir -Force | Out-Null
  $logName = $Label.ToLowerInvariant().Replace(' ', '-')
  $stdout = Join-Path $logDir "$logName.out.log"
  $stderr = Join-Path $logDir "$logName.err.log"
  $argumentLine = (@($Arguments | ForEach-Object { '"' + $_.Replace('"', '\"') + '"' }) -join ' ')
  $process = Start-Process -FilePath $Executable -ArgumentList $argumentLine -WorkingDirectory (Split-Path -Parent $Executable) -PassThru -WindowStyle Hidden -RedirectStandardOutput $stdout -RedirectStandardError $stderr
  Write-Host "Iniciado $Label (PID $($process.Id)) em 127.0.0.1:$Port; logs em $logDir."
  try {
    Wait-ForHealth $Endpoint $process $TimeoutSeconds $Label
    return $process
  } catch {
    if (-not $process.HasExited) { Stop-Process -Id $process.Id -Force -ErrorAction SilentlyContinue }
    throw
  }
}

$config = Read-SimpleToml $ConfigPath
$ownedProcesses = [Collections.Generic.List[System.Diagnostics.Process]]::new()
try {
  if (-not $TextOnly) {
    $speech = Get-ProviderForRoute $config.Providers $config.Routes 'speech'
    if ($speech -and $speech.kind -eq 'openai-transcribe' -and (Test-LoopbackEndpoint $speech.endpoint)) {
      $whisperExe = Join-Path $runtimeDir 'whisper\whisper-server.exe'
      $modelsDir = Join-Path $runtimeDir 'models'
      $availableModels = @(Get-ChildItem -LiteralPath $modelsDir -Filter 'ggml-*.bin' -File -ErrorAction SilentlyContinue)
      $model = $null
      foreach ($preferredName in @('ggml-large-v3-turbo-q5_0.bin', 'ggml-small-q5_1.bin', 'ggml-base-q5_1.bin')) {
        $model = $availableModels | Where-Object { $_.Name -eq $preferredName } | Select-Object -First 1
        if ($model) { break }
      }
      if (-not $model -and $availableModels.Count -gt 0) { $model = $availableModels | Sort-Object Name | Select-Object -First 1 }
      if (-not $model) { throw "Modelo Whisper ausente em $modelsDir. Execute scripts\setup-local-voice.ps1 -AcceptDownloads -RuntimeDir '$runtimeDir'." }
      $port = Get-EndpointPort $speech.endpoint 8080
      $whisperThreads = [Math]::Min(8, [Math]::Max(4, [Environment]::ProcessorCount - 2))
      $whisperArgs = @('--host', '127.0.0.1', '--port', [string]$port, '--inference-path', '/v1/audio/transcriptions', '-l', 'pt', '-t', [string]$whisperThreads, '-m', $model.FullName)
      $started = Start-Worker $whisperExe $whisperArgs $speech.endpoint $port 'whisper-server' 45
      if ($started) { $ownedProcesses.Add($started) }
    }
  }

  $brain = Get-ProviderForRoute $config.Providers $config.Routes 'brain'
  if ($brain -and $brain.kind -in @('llama.cpp', 'llama-cpp', 'llamacpp') -and (Test-LoopbackEndpoint $brain.endpoint)) {
    $llamaExe = Join-Path $runtimeDir 'llama\llama-server.exe'
    $llamaModels = Join-Path $runtimeDir 'llama\models'
    $modelPath = Join-Path $llamaModels 'Qwen3VL-2B-Instruct-Q4_K_M.gguf'
    $mmprojPath = Join-Path $llamaModels 'mmproj-Qwen3VL-2B-Instruct-F16.gguf'
    if (-not (Test-Path -LiteralPath $modelPath -PathType Leaf) -or -not (Test-Path -LiteralPath $mmprojPath -PathType Leaf)) {
      throw "Modelo Qwen3-VL e mmproj ausentes em $llamaModels. Execute scripts\setup-local-voice.ps1 -WithLocalVlm -AcceptDownloads -RuntimeDir '$runtimeDir'."
    }
    $port = Get-EndpointPort $brain.endpoint 8081
    $modelAlias = $brain.model
    $llamaArgs = @('--host', '127.0.0.1', '--port', [string]$port, '-m', $modelPath, '--mmproj', $mmprojPath, '--alias', $modelAlias, '-ngl', '99', '--ctx-size', '8192', '--parallel', '1', '-ctk', 'q8_0', '-ctv', 'q8_0')
    $started = Start-Worker $llamaExe $llamaArgs $brain.endpoint $port 'llama-server' 180
    if ($started) { $ownedProcesses.Add($started) }
  } elseif ($brain -and $brain.kind -eq 'ollama') {
    if (-not (Test-LoopbackEndpoint $brain.endpoint)) { throw 'Ollama endpoint must be loopback for local-only model verification.' }
    if ($brain.model.IndexOf(':cloud', [StringComparison]::OrdinalIgnoreCase) -ge 0) { throw 'Ollama :cloud nao e permitido nesta configuracao; selecione uma tag local sem :cloud.' }
    $ollamaTags = "$($brain.endpoint.TrimEnd('/'))/api/tags"
    try { $tagResponse = Invoke-RestMethod -Uri $ollamaTags -TimeoutSec 3 } catch { throw "Ollama nao respondeu em $ollamaTags. Inicie Ollama e carregue $($brain.model)." }
    $installedNames = @($tagResponse.models | ForEach-Object { $_.name })
    if ($brain.model -notin $installedNames) { throw "O modelo Ollama '$($brain.model)' nao esta instalado localmente. Execute: ollama pull $($brain.model)" }
  }

  $manifestPath = Join-Path $repoRoot 'apps\lowfly\Cargo.toml'
  $packageTargetDir = Join-Path (Split-Path -Parent $manifestPath) 'target'
  $existingTargetDirs = @()
  if (-not [string]::IsNullOrWhiteSpace($env:CARGO_TARGET_DIR)) {
    $existingTargetDirs += [IO.Path]::GetFullPath($env:CARGO_TARGET_DIR)
  }
  $existingTargetDirs += $packageTargetDir
  $binaryPath = Find-LowFlyBinary $existingTargetDirs -Release:$Release
  if (-not $binaryPath -or -not (Test-Path -LiteralPath $binaryPath -PathType Leaf)) {
    $cargo = Get-Command 'cargo.exe' -ErrorAction SilentlyContinue
    if (-not $cargo) { throw 'cargo.exe nao encontrado no PATH; instale Rust e tente novamente.' }
    $oldBuildJobs = $env:CARGO_BUILD_JOBS
    $oldTargetDir = $env:CARGO_TARGET_DIR
    if (-not [string]::IsNullOrWhiteSpace($oldTargetDir)) {
      $buildTargetDir = [IO.Path]::GetFullPath($oldTargetDir)
    } else {
      $buildTargetDir = $packageTargetDir
    }
    try {
      $env:CARGO_BUILD_JOBS = '1'
      $env:CARGO_TARGET_DIR = $buildTargetDir
      $cargoArgs = @('build', '--locked', '--manifest-path', $manifestPath, '--bin', 'lowfly')
      if ($Release) { $cargoArgs += '--release' }
      & $cargo.Source @cargoArgs
      if ($LASTEXITCODE -ne 0) { throw "cargo build terminou com codigo $LASTEXITCODE." }
    } finally {
      if ($null -eq $oldBuildJobs) { Remove-Item Env:CARGO_BUILD_JOBS -ErrorAction SilentlyContinue }
      else { $env:CARGO_BUILD_JOBS = $oldBuildJobs }
      if ($null -eq $oldTargetDir) { Remove-Item Env:CARGO_TARGET_DIR -ErrorAction SilentlyContinue }
      else { $env:CARGO_TARGET_DIR = $oldTargetDir }
    }
    $binaryPath = Find-LowFlyBinary @($buildTargetDir, $packageTargetDir) -Release:$Release
  }
  if (-not $binaryPath -or -not (Test-Path -LiteralPath $binaryPath -PathType Leaf)) { throw "Binario LowFly nao encontrado em $($existingTargetDirs -join ', ')." }

  Write-Output 'Verificando configuracao e dependencias com doctor --json:'
  & $binaryPath '--config' $ConfigPath 'doctor' '--json'
  if ($LASTEXITCODE -ne 0) { throw "doctor --json terminou com codigo $LASTEXITCODE." }

  $runArgs = @('--config', $ConfigPath, 'run')
  if ($TextOnly) { $runArgs += '--text-only' }
  Write-Output ("Iniciando LowFly: lowfly {0}" -f ($runArgs -join ' '))
  & $binaryPath @runArgs
  if ($LASTEXITCODE -ne 0) { throw "lowfly run terminou com codigo $LASTEXITCODE." }
} finally {
  for ($index = $ownedProcesses.Count - 1; $index -ge 0; $index--) {
    $process = $ownedProcesses[$index]
    if (-not $process.HasExited) {
      Stop-Process -Id $process.Id -Force -ErrorAction SilentlyContinue
      try { $null = $process.WaitForExit(5000) } catch { }
      Write-Output "Encerrado worker iniciado por este launcher (PID $($process.Id))."
    }
  }
}
