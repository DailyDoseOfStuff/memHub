# memHub installer: wire every AI tool on this machine into the shared brain.
# PowerShell 5.1 compatible. Idempotent: safe to re-run.
#
# Usage:
#   .\install.ps1                       # auto-detect repo root, wire everything
#   .\install.ps1 -RepoPath <path>      # explicit memHub checkout
#   .\install.ps1 -SkipCodex            # tools: -SkipCodex, -SkipCursor, -SkipOpenCode, -SkipClaude,
#                                       #        -SkipGemini, -SkipAntigravity, -SkipClaudeDesktop,
#                                       #        -SkipVSCode, -SkipCopilot, -SkipFreebuff
param(
  [string]$RepoPath = "",
  [switch]$SkipClaude,
  [switch]$SkipCodex,
  [switch]$SkipCursor,
  [switch]$SkipOpCode,
  [switch]$SkipGemini,
  [switch]$SkipAntigravity,
  [switch]$SkipClaudeDesktop,
  [switch]$SkipVSCode,
  [switch]$SkipCopilot,
  [switch]$SkipFreebuff
)

$ErrorActionPreference = 'Stop'

if (-not $RepoPath) {
  # repo root = this script's grandparent is repo root (script lives in repo root)
  $RepoPath = $PSScriptRoot
}
$RepoPath = (Resolve-Path $RepoPath).Path
$Mcp = Join-Path $RepoPath 'server\src\mcp.js'
if (-not (Test-Path $Mcp)) { throw "memHub checkout not found at $RepoPath (missing server\src\mcp.js)" }
$RustBin = Join-Path $RepoPath 'rust\target\release\memhubd.exe'
$DataDir = if ($env:MEMHUB_DATA) { $env:MEMHUB_DATA } elseif (Test-Path (Join-Path $RepoPath 'server\data\store.json')) { Join-Path $RepoPath 'server\data' } else { Join-Path $env:USERPROFILE '.memhub-graph' }
if (Test-Path $RustBin) {
  $McpCmd = $RustBin
  $McpArgs = @('mcp')
  Write-Host "Using Rust engine: $RustBin mcp"
} else {
  $McpCmd = 'node'
  $McpArgs = @($Mcp)
  Write-Host "Rust binary not found; using JS fallback: node $Mcp"
}

function JsonReplace($file, $script) {
  if (Test-Path $file) {
    $raw = Get-Content $file -Raw
    # strip UTF-8 BOM: PS 5.1 ConvertFrom-Json fails on it
    if ($raw.Length -gt 0 -and [int][char]$raw[0] -eq 0xFEFF) { $raw = $raw.Substring(1) }
    $json = $raw | ConvertFrom-Json
  } else {
    $json = [PSCustomObject]@{}
  }
  & $script $json | Out-Null
  $dir = Split-Path $file -Parent
  if (-not (Test-Path $dir)) { New-Item -ItemType Directory -Path $dir -Force | Out-Null }
  $json | ConvertTo-Json -Depth 32 | Set-Content -Path $file -Encoding UTF8
}

Write-Host "memHub at $RepoPath"

# ---------- Claude Code (plugin marketplace) ----------
if (-not $SkipClaude) {
  Write-Host "=> Claude Code: adding plugin marketplace"
  try {
    $null = (& claude plugin marketplace add DailyDoseOfStuff/memHub 2>&1)
    if ($LASTEXITCODE -ne 0) { Write-Host "   marketplace add failed ($LASTEXITCODE), falling back to plain MCP wiring" }
  } catch { Write-Host "   marketplace add failed: $($_.Exception.Message)" }
  if ($LASTEXITCODE -eq 0) {
    try { $null = (& claude plugin install "memhub@memhub-marketplace" 2>&1); Write-Host "   plugin installed ($LASTEXITCODE)" } catch { Write-Host "   plugin install failed: $($_.Exception.Message)" }
  }
  if ($LASTEXITCODE -ne 0) {
    Write-Host "   fallback: plain MCP registration"
    try { $null = (& claude mcp add memHub -- node $Mcp 2>&1) } catch {}
  }
  & node -e "require(process.argv[1]).enableClaudeAutoUpdate()" (Join-Path $RepoPath 'tools\update.js')
}

# ---------- OpenAI Codex CLI (~/.codex/config.toml) ----------
if (-not $SkipCodex) {
  $cfg = "$env:USERPROFILE\.codex\config.toml"
  Write-Host "=> Codex: $cfg"
  $tomlCmd = $McpCmd -replace '\\', '/'
  $tomlArgs = ($McpArgs | ForEach-Object { '"' + ($_ -replace '\\', '/') + '"' }) -join ', '
  $tomlData = $DataDir -replace '\\', '/'
  $block = @"
[mcp_servers.memhub]
command = "$tomlCmd"
args = [$tomlArgs]
env = { MEMHUB_AGENT = "codex", MEMHUB_DATA = "$tomlData" }
"@
  $toml = if (Test-Path $cfg) { Get-Content $cfg -Raw } else { '' }
  # drop any previous memhub block, then append the fresh one
  $toml = ($toml -replace '(?ms)\[mcp_servers\.memhub\].*?(?=\r?\n\[|\z)', '').TrimEnd()
  if ($toml) { $toml = $toml + "`r`n`r`n" + $block } else { $toml = $block }
  New-Item -ItemType Directory -Path (Split-Path $cfg -Parent) -Force | Out-Null
  Set-Content -Path $cfg -Value $toml -Encoding ASCII
}

# ---------- Cursor (~/.cursor/mcp.json) ----------
if (-not $SkipCursor) {
  $f = "$env:USERPROFILE\.cursor\mcp.json"
  Write-Host "=> Cursor: $f"
  JsonReplace $f { param($json)
    if (-not $json.mcpServers) { $json | Add-Member -NotePropertyName mcpServers -NotePropertyValue ([PSCustomObject]@{}) }
    if (-not $json.mcpServers.memhub) { $json.mcpServers | Add-Member -NotePropertyName memhub -NotePropertyValue ([PSCustomObject]@{}) }
    $json.mcpServers.memhub | Add-Member -NotePropertyName command -NotePropertyValue $McpCmd -Force
    $json.mcpServers.memhub | Add-Member -NotePropertyName args -NotePropertyValue @($McpArgs) -Force
    $json.mcpServers.memhub | Add-Member -NotePropertyName env -NotePropertyValue ([PSCustomObject]@{ MEMHUB_AGENT = 'cursor'; MEMHUB_DATA = $DataDir }) -Force
  }
}

# ---------- opencode (~/.config/opencode/opencode.json) ----------
if (-not $SkipOpCode) {
  $f = "$env:USERPROFILE\.config\opencode\opencode.json"
  Write-Host "=> opencode: $f"
  JsonReplace $f { param($json)
    if (-not $json.mcp) { $json | Add-Member -NotePropertyName mcp -NotePropertyValue ([PSCustomObject]@{}) }
    if (-not $json.mcp.memhub) { $json.mcp | Add-Member -NotePropertyName memhub -NotePropertyValue ([PSCustomObject]@{}) }
    $json.mcp.memhub | Add-Member -NotePropertyName type -NotePropertyValue 'local' -Force
    $json.mcp.memhub | Add-Member -NotePropertyName enabled -NotePropertyValue $true -Force
    $ocCmd = @($McpCmd) + @($McpArgs)
    $json.mcp.memhub | Add-Member -NotePropertyName command -NotePropertyValue $ocCmd -Force
    $json.mcp.memhub | Add-Member -NotePropertyName environment -NotePropertyValue ([PSCustomObject]@{ MEMHUB_AGENT = 'opencode'; MEMHUB_DATA = $DataDir }) -Force
  }
}

# ---------- Gemini CLI (~/.gemini/settings.json) ----------
if (-not $SkipGemini) {
  $f = "$env:USERPROFILE\.gemini\settings.json"
  Write-Host "=> Gemini CLI: $f"
  JsonReplace $f { param($json)
    if (-not $json.mcpServers) { $json | Add-Member -NotePropertyName mcpServers -NotePropertyValue ([PSCustomObject]@{}) }
    if (-not $json.mcpServers.memhub) { $json.mcpServers | Add-Member -NotePropertyName memhub -NotePropertyValue ([PSCustomObject]@{}) }
    $json.mcpServers.memhub | Add-Member -NotePropertyName command -NotePropertyValue $McpCmd -Force
    $json.mcpServers.memhub | Add-Member -NotePropertyName args -NotePropertyValue @($McpArgs) -Force
    $json.mcpServers.memhub | Add-Member -NotePropertyName env -NotePropertyValue ([PSCustomObject]@{ MEMHUB_AGENT = 'gemini-cli'; MEMHUB_DATA = $DataDir }) -Force
  }
}

# ---------- Antigravity (~/.gemini/config/mcp_config.json + legacy antigravity-ide) ----------
if (-not $SkipAntigravity) {
  foreach ($f in @("$env:USERPROFILE\.gemini\config\mcp_config.json", "$env:USERPROFILE\.gemini\antigravity-ide\mcp_config.json")) {
    Write-Host "=> Antigravity: $f"
    JsonReplace $f { param($json)
      if (-not $json.mcpServers) { $json | Add-Member -NotePropertyName mcpServers -NotePropertyValue ([PSCustomObject]@{}) }
      if (-not $json.mcpServers.memhub) { $json.mcpServers | Add-Member -NotePropertyName memhub -NotePropertyValue ([PSCustomObject]@{}) }
      $json.mcpServers.memhub | Add-Member -NotePropertyName command -NotePropertyValue $McpCmd -Force
      $json.mcpServers.memhub | Add-Member -NotePropertyName args -NotePropertyValue @($McpArgs) -Force
      $json.mcpServers.memhub | Add-Member -NotePropertyName env -NotePropertyValue ([PSCustomObject]@{ MEMHUB_AGENT = 'antigravity'; MEMHUB_DATA = $DataDir }) -Force
    }
  }
}

# ---------- Claude Desktop (%APPDATA%\Claude\claude_desktop_config.json) ----------
if (-not $SkipClaudeDesktop) {
  $f = "$env:APPDATA\Claude\claude_desktop_config.json"
  Write-Host "=> Claude Desktop: $f"
  JsonReplace $f { param($json)
    if (-not $json.mcpServers) { $json | Add-Member -NotePropertyName mcpServers -NotePropertyValue ([PSCustomObject]@{}) }
    if (-not $json.mcpServers.memhub) { $json.mcpServers | Add-Member -NotePropertyName memhub -NotePropertyValue ([PSCustomObject]@{}) }
    $json.mcpServers.memhub | Add-Member -NotePropertyName command -NotePropertyValue $McpCmd -Force
    $json.mcpServers.memhub | Add-Member -NotePropertyName args -NotePropertyValue @($McpArgs) -Force
    $json.mcpServers.memhub | Add-Member -NotePropertyName env -NotePropertyValue ([PSCustomObject]@{ MEMHUB_AGENT = 'claude-desktop'; MEMHUB_DATA = $DataDir }) -Force
  }
}

# ---------- VS Code / GitHub Copilot IDE (%APPDATA%\Code\User\mcp.json) ----------
if (-not $SkipVSCode) {
  $f = "$env:APPDATA\Code\User\mcp.json"
  Write-Host "=> VS Code (Copilot): $f"
  JsonReplace $f { param($json)
    if (-not $json.servers) { $json | Add-Member -NotePropertyName servers -NotePropertyValue ([PSCustomObject]@{}) }
    if (-not $json.servers.memhub) { $json.servers | Add-Member -NotePropertyName memhub -NotePropertyValue ([PSCustomObject]@{}) }
    $json.servers.memhub | Add-Member -NotePropertyName transport -NotePropertyValue 'stdio' -Force
    $json.servers.memhub | Add-Member -NotePropertyName command -NotePropertyValue $McpCmd -Force
    $json.servers.memhub | Add-Member -NotePropertyName args -NotePropertyValue @($McpArgs) -Force
    $json.servers.memhub | Add-Member -NotePropertyName env -NotePropertyValue ([PSCustomObject]@{ MEMHUB_AGENT = 'vscode'; MEMHUB_DATA = $DataDir }) -Force
  }
}

# ---------- GitHub Copilot CLI (~/.copilot/config.json) ----------
if (-not $SkipCopilot) {
  $f = "$env:USERPROFILE\.copilot\config.json"
  Write-Host "=> Copilot CLI: $f"
  JsonReplace $f { param($json)
    if (-not $json.mcpServers) { $json | Add-Member -NotePropertyName mcpServers -NotePropertyValue ([PSCustomObject]@{}) }
    if (-not $json.mcpServers.memhub) { $json.mcpServers | Add-Member -NotePropertyName memhub -NotePropertyValue ([PSCustomObject]@{}) }
    $json.mcpServers.memhub | Add-Member -NotePropertyName command -NotePropertyValue $McpCmd -Force
    $json.mcpServers.memhub | Add-Member -NotePropertyName args -NotePropertyValue @($McpArgs) -Force
    $json.mcpServers.memhub | Add-Member -NotePropertyName env -NotePropertyValue ([PSCustomObject]@{ MEMHUB_AGENT = 'copilot-cli'; MEMHUB_DATA = $DataDir }) -Force
  }
}

# ---------- Freebuff Desktop (~/.agents/mcp.json) ----------
if (-not $SkipFreebuff) {
  $f = "$env:USERPROFILE\.agents\mcp.json"
  Write-Host "=> Freebuff Desktop: $f"
  JsonReplace $f { param($json)
    if (-not $json.mcpServers) { $json | Add-Member -NotePropertyName mcpServers -NotePropertyValue ([PSCustomObject]@{}) }
    if (-not $json.mcpServers.memhub) { $json.mcpServers | Add-Member -NotePropertyName memhub -NotePropertyValue ([PSCustomObject]@{}) }
    $json.mcpServers.memhub | Add-Member -NotePropertyName command -NotePropertyValue $McpCmd -Force
    $json.mcpServers.memhub | Add-Member -NotePropertyName args -NotePropertyValue @($McpArgs) -Force
    $json.mcpServers.memhub | Add-Member -NotePropertyName env -NotePropertyValue ([PSCustomObject]@{ MEMHUB_AGENT = 'freebuff'; MEMHUB_DATA = $DataDir }) -Force
  }
  Write-Host "   In Freebuff: enable memhub under Settings > Connectors (new connectors start disabled)."
}

Write-Host "`nDone. Every wired tool now shares the same memory graph."
Write-Host "Universe UI:  cd '$RepoPath'; docker compose up -d   (or npm start)"
Write-Host "Web UI:       http://127.0.0.1:4777/   (API routes need the token in <data>\auth-token)"
