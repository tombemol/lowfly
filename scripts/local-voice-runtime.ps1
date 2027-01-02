# Shared by the installer and the standalone launchers. Keep in sync with decide.rs.
function Get-LowFlyRuntimeDir([string]$Override) {
  if ([string]::IsNullOrWhiteSpace($Override)) { $Override = $env:LOWFLY_RUNTIME_DIR }
  # GetFullPath alone resolves against the process folder, not the PowerShell one.
  if (-not [string]::IsNullOrWhiteSpace($Override)) { return [IO.Path]::GetFullPath([IO.Path]::Combine($PWD.ProviderPath, $Override)) }
  # USERPROFILE, as the app does: $HOME can be a network drive on a work computer.
  $default = Join-Path $env:USERPROFILE '.config\lowfly\runtime'
  $legacy = Join-Path $env:USERPROFILE '.config\deskdive\runtime'
  if (-not (Test-Path -LiteralPath $default -PathType Container) -and (Test-Path -LiteralPath $legacy -PathType Container)) {
    return $legacy
  }
  return $default
}

# The programs in this folder run with the rights of this account, so no other account may change them.
function Assert-LowFlyRuntimeDir([string]$Root) {
  $rootPath = if ($Root.Length -gt 3) { $Root.TrimEnd('\') } else { $Root }
  $me = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
  $type = [Security.Principal.SecurityIdentifier]
  # This account, SYSTEM, the administrators, and whoever owns the file, which is checked below.
  $trusted = @($me, 'S-1-5-18', 'S-1-5-32-544', 'S-1-3-0')
  # Write, append, delete, change permissions or owner, and the generic forms of these.
  $write = 0x500D0046
  foreach ($path in @($rootPath) + @(Get-ChildItem -LiteralPath $rootPath -Recurse -Force | ForEach-Object { $_.FullName })) {
    $acl = Get-Acl -LiteralPath $path
    $open = @($acl.GetAccessRules($true, $true, $type) | Where-Object {
      $_.AccessControlType -eq 'Allow' -and $_.IdentityReference.Value -notin $trusted -and ([int]$_.FileSystemRights -band $write)
    })
    if ($open.Count -or $acl.GetOwner($type).Value -notin $trusted) {
      throw ("Other Windows accounts can change $path, and LowFly runs programs from there. Keep them out with:`n" +
        "icacls `"$rootPath`" /inheritance:r /grant:r `"*${me}:(OI)(CI)F`" `"*S-1-5-18:(OI)(CI)F`" `"*S-1-5-32-544:(OI)(CI)F`" /remove:g `"*S-1-5-11`" `"*S-1-5-32-545`" `"*S-1-1-0`"")
    }
  }
}

# Another account of this computer could wait on the port to hear the voice and to answer with its own commands.
function Test-OwnListener([int]$Port) {
  $me = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
  $owners = @(Get-NetTCPConnection -State Listen -LocalPort $Port -ErrorAction SilentlyContinue | Select-Object -ExpandProperty OwningProcess -Unique)
  $mine = @($owners | Where-Object {
    $process = Get-CimInstance Win32_Process -Filter "ProcessId=$_" -ErrorAction SilentlyContinue
    $process -and (Invoke-CimMethod -InputObject $process -MethodName GetOwnerSid -ErrorAction SilentlyContinue).Sid -eq $me
  })
  return ($owners.Count -gt 0 -and $mine.Count -eq $owners.Count)
}

function Get-LowFlyWhisperServer([string]$Root, [ValidateSet('auto','vulkan','cpu')][string]$Backend) {
  $gpu = Join-Path $Root 'whisper-vulkan'
  $cpu = Join-Path $Root 'whisper\whisper-server.exe'
  if ($Backend -eq 'cpu') { return $cpu }
  $files = @('whisper-server.exe','whisper.dll','ggml.dll','ggml-base.dll','ggml-vulkan.dll','ggml-cpu.dll')
  foreach ($name in $files) {
    if (-not (Test-Path -LiteralPath (Join-Path $gpu $name) -PathType Leaf)) {
      if ($Backend -eq 'vulkan') { throw "Missing $gpu\$name. Run scripts\build-whisper-vulkan.ps1 first." }
      return $cpu
    }
  }
  return Join-Path $gpu 'whisper-server.exe'
}
