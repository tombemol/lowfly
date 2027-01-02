# Use the Windows PowerShell desktop speech synthesizer. This fixture never opens the microphone.
[CmdletBinding()]
param(
  [string]$Destination = (Join-Path $env:TEMP 'lowfly-voice-clips'),
  [string]$Voice = 'Microsoft Maria Desktop'
)

$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Speech
$destination = [IO.Path]::GetFullPath([IO.Path]::Combine($PWD.ProviderPath, $Destination))
[IO.Directory]::CreateDirectory($destination) | Out-Null
$phrases = Get-Content (Join-Path $PSScriptRoot 'voice-pt.json') -Raw -Encoding utf8 | ConvertFrom-Json
$tts = New-Object System.Speech.Synthesis.SpeechSynthesizer
try {
  $tts.SelectVoice($Voice)
  $format = [System.Speech.AudioFormat.SpeechAudioFormatInfo]::new(
    16000, [System.Speech.AudioFormat.AudioBitsPerSample]::Sixteen,
    [System.Speech.AudioFormat.AudioChannel]::Mono)
  for ($i = 0; $i -lt $phrases.Length; $i++) {
    $path = Join-Path $destination "pt-$i.wav"
    if (Test-Path -LiteralPath $path) { throw "Use an empty test directory. File exists: $path" }
    $tts.SetOutputToWaveFile($path, $format)
    $tts.Speak($phrases[$i])
    $tts.SetOutputToNull()
    $path
  }
} finally {
  $tts.Dispose()
}
