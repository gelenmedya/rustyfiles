param(
    [string]$ConfigDir = (Join-Path $env:APPDATA 'rustyfiles'),
    [switch]$Activate
)
$ErrorActionPreference = 'Stop'

$root = Split-Path $PSScriptRoot -Parent
# The pack keeps the theme in theme\Argus Mono; the flat theme-folder layout has it at the root.
$packed = Join-Path $root 'theme\Argus Mono'
if (Test-Path -LiteralPath (Join-Path $packed 'theme.toml')) { $source = $packed } else { $source = $root }
if (-not (Test-Path -LiteralPath (Join-Path $source 'theme.toml')) -or -not (Test-Path -LiteralPath (Join-Path $source 'icons'))) {
    throw "Theme source not found: $source"
}

$themesDir = Join-Path $ConfigDir 'themes'
$dest = Join-Path $themesDir 'Argus Mono'
New-Item -ItemType Directory -Path $themesDir -Force | Out-Null

function Get-ThemeHash([string]$folder) {
    $files = @((Get-Item -LiteralPath (Join-Path $folder 'theme.toml'))) + @(Get-ChildItem -LiteralPath (Join-Path $folder 'icons') -Recurse -File | Sort-Object FullName)
    ($files | ForEach-Object {
        $rel = $_.FullName.Substring($folder.Length)
        $rel + ':' + (Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash
    }) -join "`n"
}

function Copy-Theme([string]$from, [string]$to) {
    New-Item -ItemType Directory -Path $to -Force | Out-Null
    Copy-Item -LiteralPath (Join-Path $from 'theme.toml') -Destination (Join-Path $to 'theme.toml') -Force
    Copy-Item -LiteralPath (Join-Path $from 'icons') -Destination (Join-Path $to 'icons') -Recurse -Force
}

if (Test-Path -LiteralPath $dest) {
    if ((Get-ThemeHash $dest) -eq (Get-ThemeHash $source)) {
        Write-Host "Already up to date: $dest"
    } else {
        $backup = "$dest.backup-$(Get-Date -Format 'yyyyMMdd-HHmmss')"
        Move-Item -LiteralPath $dest -Destination $backup
        Copy-Theme $source $dest
        Write-Host "Previous theme kept at: $backup"
    }
} else {
    Copy-Theme $source $dest
}
Write-Host "Installed theme: $dest"

if ($Activate) {
    $settings = Join-Path $ConfigDir 'settings.toml'
    if (-not (Test-Path -LiteralPath $settings)) {
        throw "settings.toml not found. Open rustyfiles once, then run this script again."
    }
    $backup = "$settings.argus-mono.bak"
    Copy-Item -LiteralPath $settings -Destination $backup -Force
    $text = [IO.File]::ReadAllText($settings)
    $values = [ordered]@{ theme_folder = 'Argus Mono'; backdrop = 'solid'; accent_color = '#E4E4E4' }
    foreach ($key in $values.Keys) {
        $literal = '"' + $values[$key] + '"'
        $pattern = '(?m)^' + [regex]::Escape($key) + '\s*=\s*"[^"]*"'
        if ([regex]::IsMatch($text, $pattern)) {
            $text = [regex]::Replace($text, $pattern, "$key = $literal")
        } else {
            # Root keys must stay above the first table.
            $text = "$key = $literal`n" + $text
        }
    }
    $tmp = "$settings.argus-mono.tmp"
    [IO.File]::WriteAllText($tmp, $text, [Text.UTF8Encoding]::new($false))
    Move-Item -LiteralPath $tmp -Destination $settings -Force
    Write-Host "Activated Argus Mono (backup: $backup)"
    Write-Host 'If rustyfiles is already open, restart it fully (Ctrl+Alt+Shift+R) so the palette reloads.'
}
