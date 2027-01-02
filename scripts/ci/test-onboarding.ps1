[CmdletBinding()]
param(
  [switch]$SkipBuild
)

$ErrorActionPreference = 'Stop'
$root = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..\..')).Path
$scriptsRoot = Join-Path $root 'scripts'
$scriptFiles = @(Get-ChildItem -LiteralPath $scriptsRoot -Filter '*.ps1' -File -Recurse | Sort-Object FullName)
if ($scriptFiles.Count -eq 0) { throw 'No PowerShell scripts were found under scripts/.' }

foreach ($scriptFile in $scriptFiles) {
  $tokens = $null
  $parseErrors = $null
  [System.Management.Automation.Language.Parser]::ParseFile($scriptFile.FullName, [ref]$tokens, [ref]$parseErrors) | Out-Null
  if ($parseErrors.Count -gt 0) {
    $details = ($parseErrors | ForEach-Object { "line $($_.Extent.StartLineNumber): $($_.Message)" }) -join '; '
    throw "PowerShell parser errors in $($scriptFile.FullName): $details"
  }
}
Write-Output "Parsed $($scriptFiles.Count) PowerShell scripts with zero syntax errors."

$setupPath = Join-Path $scriptsRoot 'setup-local-voice.ps1'
$configurePath = Join-Path $scriptsRoot 'configure-lowfly.ps1'
& $setupPath -CheckOnly -WhisperModel base
& $setupPath -DryRun -WhisperModel turbo -WithLocalVlm
foreach ($preset in @('gemini-live', 'openai-realtime', 'api-plus-whisper', 'local-rx580')) {
  & $configurePath -Preset $preset -DryRun -ConfigPath (Join-Path $env:TEMP "lowfly-$preset.toml")
}
& $configurePath -Preset api-plus-whisper -ApiProvider openrouter -DryRun
& $configurePath -Preset local-rx580 -LocalBackend ollama -DryRun
Write-Output 'Setup CheckOnly and all onboarding DryRun presets completed.'

$generatedConfigs = @()
foreach ($apiProvider in @('deepseek', 'openai', 'anthropic', 'gemini-http', 'openrouter')) {
  $generatedPath = Join-Path $env:TEMP ('lowfly-onboarding-' + [guid]::NewGuid().ToString('N') + '.toml')
  & $configurePath -Preset api-plus-whisper -ApiProvider $apiProvider -NoApiKeyPrompt -ConfigPath $generatedPath
  $generatedConfigs += $generatedPath
}
$ollamaConfig = Join-Path $env:TEMP ('lowfly-onboarding-' + [guid]::NewGuid().ToString('N') + '.toml')
& $configurePath -Preset local-rx580 -LocalBackend ollama -NoApiKeyPrompt -ConfigPath $ollamaConfig
$generatedConfigs += $ollamaConfig

$exampleDir = Join-Path $root 'apps\lowfly\examples'
$examples = @(
  (Join-Path $exampleDir 'gemini-live.toml'),
  (Join-Path $exampleDir 'openai-realtime.toml'),
  (Join-Path $exampleDir 'api-plus-local-voice.toml'),
  (Join-Path $exampleDir 'local-rx580-ptbr.toml')
)
$validationConfigs = @($examples) + @($generatedConfigs)
$pythonCode = "import pathlib,sys,tomllib`n[ tomllib.loads(pathlib.Path(p).read_text(encoding='utf-8')) for p in sys.argv[1:] ]`nprint('Validated TOML syntax for', len(sys.argv)-1, 'configs.')"
$pythonCheckPath = Join-Path $env:TEMP ('lowfly-toml-check-' + [guid]::NewGuid().ToString('N') + '.py')
[IO.File]::WriteAllText($pythonCheckPath, $pythonCode, [Text.UTF8Encoding]::new($false))
$pythonLauncher = Get-Command 'py.exe' -ErrorAction SilentlyContinue
try {
  if ($pythonLauncher) {
    & $pythonLauncher.Source '-3.11' $pythonCheckPath @validationConfigs
  } else {
    $python = Get-Command 'python.exe' -ErrorAction SilentlyContinue
    if (-not $python) { throw 'Python 3.11+ is required to validate example TOML with tomllib.' }
    & $python.Source $pythonCheckPath @validationConfigs
  }
} finally {
  Remove-Item -LiteralPath $pythonCheckPath -Force -ErrorAction SilentlyContinue
}
if ($LASTEXITCODE -ne 0) { throw 'Python tomllib rejected an onboarding TOML example.' }

$manifestPath = Join-Path $root 'apps\lowfly\Cargo.toml'
if ($SkipBuild) {
  Write-Output 'Skipped Cargo build and AppConfig schema validation (-SkipBuild).'
} else {
  $cargo = Get-Command 'cargo.exe' -ErrorAction SilentlyContinue
  if (-not $cargo) { throw 'cargo.exe is required for AppConfig schema validation.' }
  $oldBuildJobs = $env:CARGO_BUILD_JOBS
  $oldTargetDir = $env:CARGO_TARGET_DIR
  if ([string]::IsNullOrWhiteSpace($oldTargetDir)) {
    $cargoTargetDir = Join-Path $root 'apps\lowfly\target'
  } else {
    $cargoTargetDir = [IO.Path]::GetFullPath($oldTargetDir)
  }
  try {
    $env:CARGO_BUILD_JOBS = '1'
    $env:CARGO_TARGET_DIR = $cargoTargetDir
    & $cargo.Source 'build' '--locked' '--manifest-path' $manifestPath '--bin' 'lowfly'
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed with exit code $LASTEXITCODE." }
  } finally {
    if ($null -eq $oldBuildJobs) { Remove-Item Env:CARGO_BUILD_JOBS -ErrorAction SilentlyContinue }
    else { $env:CARGO_BUILD_JOBS = $oldBuildJobs }
    if ($null -eq $oldTargetDir) { Remove-Item Env:CARGO_TARGET_DIR -ErrorAction SilentlyContinue }
    else { $env:CARGO_TARGET_DIR = $oldTargetDir }
  }
  $binaryPath = Join-Path (Join-Path $cargoTargetDir 'debug') 'lowfly.exe'
  if (-not (Test-Path -LiteralPath $binaryPath -PathType Leaf)) { throw "Cargo build completed without producing lowfly.exe in $(Join-Path $cargoTargetDir 'debug')." }
  foreach ($example in $validationConfigs) {
    & $binaryPath '--config' $example 'config' 'show' '--json' *> $null
    if ($LASTEXITCODE -ne 0) { throw "AppConfig rejected $example (exit code $LASTEXITCODE)." }
    Write-Output "AppConfig schema accepted $([IO.Path]::GetFileName($example))."
  }
}

foreach ($generatedPath in $generatedConfigs) { Remove-Item -LiteralPath $generatedPath -Force -ErrorAction SilentlyContinue }

Write-Output 'Onboarding checks passed.'
