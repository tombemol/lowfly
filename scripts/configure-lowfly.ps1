[CmdletBinding()]
param(
  [ValidateSet('gemini-live', 'openai-realtime', 'api-plus-whisper', 'local-rx580')]
  [string]$Preset,
  [ValidateSet('deepseek', 'openai', 'anthropic', 'gemini-http', 'openrouter')]
  [string]$ApiProvider,
  [ValidateSet('llama', 'ollama')]
  [string]$LocalBackend,
  [switch]$DryRun,
  [switch]$NoApiKeyPrompt,
  [string]$ConfigPath
)

$ErrorActionPreference = 'Stop'
$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$configDir = Join-Path $HOME '.config\deskdive'
if (-not $ConfigPath) { $ConfigPath = Join-Path $configDir 'deskdive.toml' }

function Get-ApiPreset([string]$Name) {
  switch ($Name) {
    'deepseek' { return [pscustomobject]@{ Kind = 'deepseek-chat'; Model = 'deepseek-chat'; Endpoint = 'https://api.deepseek.com'; KeyEnv = 'DEEPSEEK_API_KEY'; Label = 'DeepSeek' } }
    'openai' { return [pscustomobject]@{ Kind = 'openai-compat'; Model = 'gpt-4o-mini'; Endpoint = 'https://api.openai.com/v1'; KeyEnv = 'OPENAI_API_KEY'; Label = 'OpenAI API' } }
    'anthropic' { return [pscustomobject]@{ Kind = 'anthropic'; Model = 'claude-3-5-haiku-latest'; Endpoint = 'https://api.anthropic.com/v1'; KeyEnv = 'ANTHROPIC_API_KEY'; Label = 'Anthropic' } }
    'gemini-http' { return [pscustomobject]@{ Kind = 'gemini-http'; Model = 'gemini-2.5-flash'; Endpoint = 'https://generativelanguage.googleapis.com'; KeyEnv = 'GEMINI_API_KEY'; Label = 'Gemini HTTP' } }
    'openrouter' { return [pscustomobject]@{ Kind = 'openai-compat'; Model = 'openai/gpt-4o-mini'; Endpoint = 'https://openrouter.ai/api/v1'; KeyEnv = 'OPENROUTER_API_KEY'; Label = 'OpenRouter' } }
    default { throw "Unsupported API preset: $Name" }
  }
}

function Get-CurrentSid {
  return [Security.Principal.WindowsIdentity]::GetCurrent().User
}

function Assert-PrivateFileAcl([string]$Path) {
  $sid = Get-CurrentSid
  $acl = Get-Acl -LiteralPath $Path
  if (-not $acl.AreAccessRulesProtected -or $acl.GetOwner([Security.Principal.SecurityIdentifier]).Value -ne $sid.Value) {
    throw 'O arquivo de credenciais precisa pertencer somente ao usuário atual.'
  }
  foreach ($rule in $acl.GetAccessRules($true, $true, [Security.Principal.SecurityIdentifier])) {
    if ($rule.IdentityReference.Value -ne $sid.Value) {
      throw 'O arquivo de credenciais possui permissões para outra conta do Windows.'
    }
  }
}

function Set-PrivateFileAcl([string]$Path) {
  $sid = Get-CurrentSid
  $acl = Get-Acl -LiteralPath $Path
  $acl.SetAccessRuleProtection($true, $false)
  $acl.SetOwner($sid)
  foreach ($rule in @($acl.Access)) { $acl.RemoveAccessRuleAll($rule) }
  $access = [Security.AccessControl.FileSystemAccessRule]::new(
    $sid,
    [Security.AccessControl.FileSystemRights]::FullControl,
    [Security.AccessControl.AccessControlType]::Allow
  )
  $acl.SetAccessRule($access)
  Set-Acl -LiteralPath $Path -AclObject $acl
  Assert-PrivateFileAcl $Path
}

function Save-ApiKey([string]$Name, [Security.SecureString]$SecureKey) {
  $pointer = [IntPtr]::Zero
  $key = $null
  $tempPath = $null
  try {
    $pointer = [Runtime.InteropServices.Marshal]::SecureStringToBSTR($SecureKey)
    $key = [Runtime.InteropServices.Marshal]::PtrToStringBSTR($pointer)
    if ([string]::IsNullOrWhiteSpace($key)) { return $false }
    if ($key.Contains('"') -or $key.Contains("`r") -or $key.Contains("`n") -or $key.Contains([char]0)) {
      throw 'A chave precisa ser uma linha sem aspas duplas.'
    }

    New-Item -ItemType Directory -Path $configDir -Force | Out-Null
    $envPath = Join-Path $configDir 'env'
    $lines = @()
    if (Test-Path -LiteralPath $envPath -PathType Leaf) {
      Assert-PrivateFileAcl $envPath
      $source = [IO.File]::ReadAllText($envPath)
      foreach ($line in ($source -split "`r?`n")) {
        if ($line -notmatch "^\s*(?:export\s+)?$([regex]::Escape($Name))\s*=") { $lines += $line }
      }
    }
    while ($lines.Count -gt 0 -and [string]::IsNullOrWhiteSpace($lines[$lines.Count - 1])) {
      if ($lines.Count -eq 1) { $lines = @(); break }
      $lines = @($lines[0..($lines.Count - 2)])
    }
    $lines += "$Name=`"$key`""
    $content = ($lines -join [Environment]::NewLine) + [Environment]::NewLine
    $tempPath = Join-Path $configDir ('.env.' + [guid]::NewGuid().ToString('N') + '.tmp')
    $stream = [IO.File]::Open($tempPath, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write, [IO.FileShare]::None)
    $stream.Dispose()
    Set-PrivateFileAcl $tempPath
    [IO.File]::WriteAllText($tempPath, $content, [Text.UTF8Encoding]::new($false))
    Move-Item -LiteralPath $tempPath -Destination $envPath -Force
    $tempPath = $null
    Assert-PrivateFileAcl $envPath
    return $true
  } finally {
    if ($pointer -ne [IntPtr]::Zero) { [Runtime.InteropServices.Marshal]::ZeroFreeBSTR($pointer) }
    $key = $null
    if ($tempPath -and (Test-Path -LiteralPath $tempPath)) { Remove-Item -LiteralPath $tempPath -Force }
  }
}

function New-ApiWhisperConfig([pscustomobject]$Api) {
  return @"
# $($Api.Label) brain plus local whisper.cpp transcription.
version = 1

[providers.api]
kind = "$($Api.Kind)"
endpoint = "$($Api.Endpoint)"
model = "$($Api.Model)"
api_key_env = "$($Api.KeyEnv)"

[providers.whisper]
kind = "openai-transcribe"
endpoint = "http://127.0.0.1:8080/v1"
model = "whisper-1"
language = "pt"
stream_sse = false

[providers.win_tts]
kind = "windows-tts"
language = "pt-BR"

[routing]
speech = "whisper"
tts = "windows-tts"
brain = "api"
decide = "local"
motor = "direct"
verify = "os"

[ui]
locale = "pt-BR"
"@
}

function New-OllamaConfig {
  return @'
# Ollama local, sem modelo cloud; a verificação de :cloud é feita pelo launcher.
version = 1

[providers.local_vlm]
kind = "ollama"
endpoint = "http://127.0.0.1:11434"
model = "qwen3-vl:2b"

[providers.whisper]
kind = "openai-transcribe"
endpoint = "http://127.0.0.1:8080/v1"
model = "whisper-1"
language = "pt"
stream_sse = false

[providers.win_tts]
kind = "windows-tts"
language = "pt-BR"

[routing]
speech = "whisper"
tts = "windows-tts"
brain = "local_vlm"
decide = "local"
motor = "direct"
verify = "os"

[ui]
locale = "pt-BR"
'@
}

if (-not $Preset) {
  Write-Output 'Assistente de configuração DeskDive (PT-BR)'
  Write-Output '1) Gemini Live (voz + tela em tempo real)'
  Write-Output '2) OpenAI Realtime (voz + tela em tempo real)'
  Write-Output '3) API + Whisper local'
  Write-Output '4) RX 580 local (Qwen3-VL + Whisper)'
  $choice = Read-Host 'Escolha 1, 2, 3 ou 4'
  switch ($choice) {
    '1' { $Preset = 'gemini-live' }
    '2' { $Preset = 'openai-realtime' }
    '3' { $Preset = 'api-plus-whisper' }
    '4' { $Preset = 'local-rx580' }
    default { throw 'Escolha inválida.' }
  }
}

$api = $null
$keyEnv = $null
$configText = $null
switch ($Preset) {
  'gemini-live' {
    $templatePath = Join-Path $repoRoot 'apps\lowfly\examples\gemini-live.toml'
    $configText = [IO.File]::ReadAllText($templatePath)
    $keyEnv = 'GEMINI_API_KEY'
  }
  'openai-realtime' {
    $templatePath = Join-Path $repoRoot 'apps\lowfly\examples\openai-realtime.toml'
    $configText = [IO.File]::ReadAllText($templatePath)
    $keyEnv = 'OPENAI_API_KEY'
  }
  'api-plus-whisper' {
    if (-not $ApiProvider) {
      if ($PSBoundParameters.ContainsKey('Preset')) {
        $ApiProvider = 'deepseek'
      } else {
        Write-Output 'Provedor para o cérebro (brain): 1) DeepSeek 2) OpenAI 3) Anthropic 4) Gemini HTTP 5) OpenRouter'
        $apiChoice = Read-Host 'Escolha 1 a 5'
        switch ($apiChoice) {
          '1' { $ApiProvider = 'deepseek' }
          '2' { $ApiProvider = 'openai' }
          '3' { $ApiProvider = 'anthropic' }
          '4' { $ApiProvider = 'gemini-http' }
          '5' { $ApiProvider = 'openrouter' }
          default { throw 'Escolha de provedor inválida.' }
        }
      }
    }
    $api = Get-ApiPreset $ApiProvider
    if ($ApiProvider -eq 'deepseek') {
      $templatePath = Join-Path $repoRoot 'apps\lowfly\examples\api-plus-local-voice.toml'
      $configText = [IO.File]::ReadAllText($templatePath)
    } else {
      $configText = New-ApiWhisperConfig $api
    }
    $keyEnv = $api.KeyEnv
  }
  'local-rx580' {
    if (-not $LocalBackend) {
      if ($PSBoundParameters.ContainsKey('Preset')) {
        $LocalBackend = 'llama'
      } elseif (-not $DryRun) {
        $backendChoice = Read-Host 'Backend local: 1) llama.cpp Vulkan/RX 580 2) Ollama local'
        if ($backendChoice -eq '2') { $LocalBackend = 'ollama' } else { $LocalBackend = 'llama' }
      } else {
        $LocalBackend = 'llama'
      }
    }
    if ($LocalBackend -eq 'llama') {
      $templatePath = Join-Path $repoRoot 'apps\lowfly\examples\local-rx580-ptbr.toml'
      $configText = [IO.File]::ReadAllText($templatePath)
    } else {
      $configText = New-OllamaConfig
    }
  }
}

Write-Output "Preset: $Preset"
Write-Output "Arquivo de configuração: $ConfigPath"
if ($api) { Write-Output "Provedor de API: $($api.Label); chave em env como $keyEnv" }
if ($Preset -eq 'gemini-live' -or $Preset -eq 'openai-realtime') { Write-Output "A chave necessária será salva como $keyEnv em $configDir\env." }
if ($Preset -eq 'local-rx580') { Write-Output "Backend local: $LocalBackend" }
if ($DryRun) {
  Write-Output 'DryRun: nenhum arquivo será escrito e nenhuma chave será solicitada.'
  return
}

if ($keyEnv -and -not $NoApiKeyPrompt) {
  $secureKey = Read-Host -AsSecureString -Prompt "Chave de API para $keyEnv (entrada oculta; Enter para configurar depois)"
  if ($secureKey.Length -gt 0) {
    if (Save-ApiKey $keyEnv $secureKey) { Write-Output "Chave salva com ACL restrita ao usuário em $configDir\env." }
  }
}

$configParent = Split-Path -Parent $ConfigPath
if ($configParent) { New-Item -ItemType Directory -Path $configParent -Force | Out-Null }
$tempConfig = "$ConfigPath.$([guid]::NewGuid().ToString('N')).tmp"
try {
  [IO.File]::WriteAllText($tempConfig, $configText.TrimStart("`r", "`n") + [Environment]::NewLine, [Text.UTF8Encoding]::new($false))
  Move-Item -LiteralPath $tempConfig -Destination $ConfigPath -Force
} finally {
  if (Test-Path -LiteralPath $tempConfig) { Remove-Item -LiteralPath $tempConfig -Force }
}
Write-Output "Configuração escrita em $ConfigPath."
