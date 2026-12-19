param(
    [ValidateSet('Orbit', 'Monolith', 'Signal', 'Topography', 'Grid', 'Horizon')]
    [string]$Style = 'Orbit',
    [ValidateSet('1920x1080', '2560x1440', '3840x2160')]
    [string]$Size = '1920x1080',
    [string]$Path
)
$ErrorActionPreference = 'Stop'

$root = Split-Path $PSScriptRoot -Parent
if (-not $Path) {
    $slug = $Style.ToLowerInvariant()
    $Path = Join-Path $root "wallpapers\argus-mono-$slug-$Size.png"
}
$full = (Resolve-Path -LiteralPath $Path).Path

Add-Type -TypeDefinition @'
using System.Runtime.InteropServices;
public static class ArgusWallpaper {
    [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    public static extern bool SystemParametersInfo(int action, int param, string path, int flags);
}
'@

$desktop = 'HKCU:\Control Panel\Desktop'
Set-ItemProperty -Path $desktop -Name WallpaperStyle -Value '10'   # Fill
Set-ItemProperty -Path $desktop -Name TileWallpaper -Value '0'
if (-not [ArgusWallpaper]::SystemParametersInfo(20, 0, $full, 3)) {
    throw "Windows did not accept the wallpaper: $full"
}
Write-Host "Wallpaper set: $full"
