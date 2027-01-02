$ErrorActionPreference = 'Stop'

$root = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..\..')).Path
$files = @(
  'README.md',
  'THIRD_PARTY_NOTICES.md',
  'docs/ARCHITECTURE.md',
  'docs/UPSTREAM_AUDIT.md',
  'docs/SECURITY.md',
  'docs/ROADMAP.md',
  'docs/COMPATIBILITY.md',
  'docs/FORK_EVALUATION.md'
)

foreach ($relativePath in $files) {
  $fullPath = Join-Path $root $relativePath
  if (-not (Test-Path -LiteralPath $fullPath -PathType Leaf)) {
    throw "Required document is missing: $relativePath"
  }

  $content = [System.IO.File]::ReadAllText($fullPath)
  if ([System.Text.RegularExpressions.Regex]::IsMatch($content, '(?m)[ \t]+$')) {
    throw "Trailing whitespace found in $relativePath"
  }

  $links = [System.Text.RegularExpressions.Regex]::Matches($content, '\[[^\]]+\]\(([^)]+)\)')
  foreach ($link in $links) {
    $target = $link.Groups[1].Value
    if ($target.StartsWith('https://') -or $target.StartsWith('http://') -or $target.StartsWith('#')) {
      continue
    }

    $targetPath = ($target -split '#', 2)[0]
    if (-not $targetPath) {
      continue
    }

    $resolvedTarget = Join-Path (Split-Path -Parent $fullPath) $targetPath
    if (-not (Test-Path -LiteralPath $resolvedTarget -PathType Leaf)) {
      throw "Broken local Markdown link in ${relativePath}: $target"
    }
  }
}

Write-Output "Validated $($files.Count) documents and their local links."
