# Packages the built plugin as the zip players extract into the game folder:
# DefianceLoader/plugins/ holding the DLL and its manifest. Prints the zip's path.
#
#     powershell -ExecutionPolicy Bypass -File package.ps1 [-BuildDir DIR] [-OutDir DIR]
param(
    [string] $BuildDir = "{{build_dir}}",
    [string] $OutDir = "dist"
)
$ErrorActionPreference = "Stop"
# Relative paths are the project folder's, wherever this is run from.
Push-Location $PSScriptRoot
try {
    $manifestFile = "{{crate}}.plugin.json"
    $manifest = Get-Content -Raw $manifestFile | ConvertFrom-Json
    $dll = Join-Path $BuildDir $manifest.dll
    if (-not (Test-Path $dll)) {
        throw "$dll is missing; build the plugin first"
    }

    New-Item -ItemType Directory -Force $OutDir | Out-Null
    $zip = Join-Path (Resolve-Path $OutDir).Path "{{name}}-$($manifest.version).zip"
    if (Test-Path $zip) {
        Remove-Item $zip
    }
    # Entries are written one by one so their names use "/" on every PowerShell.
    Add-Type -AssemblyName System.IO.Compression, System.IO.Compression.FileSystem
    $archive = [System.IO.Compression.ZipFile]::Open($zip, "Create")
    try {
        foreach ($file in @($dll, $manifestFile)) {
            $entry = "DefianceLoader/plugins/" + (Split-Path -Leaf $file)
            $source = (Resolve-Path $file).Path
            [void][System.IO.Compression.ZipFileExtensions]::CreateEntryFromFile($archive, $source, $entry)
        }
    } finally {
        $archive.Dispose()
    }
    Write-Output $zip
} finally {
    Pop-Location
}
