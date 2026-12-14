param([string]$Version = '1.0.3')

$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.IO.Compression.FileSystem
$carpeta = $PSScriptRoot
$padre = Split-Path -Parent $carpeta
$origen = Join-Path $padre 'cora-local-1.0.2.vsix'
if (-not (Test-Path -LiteralPath $origen -PathType Leaf)) {
    $origen = Join-Path $padre 'cora-local-1.0.1.vsix'
}
$destino = Join-Path $padre "cora-local-$Version.vsix"
if (Test-Path -LiteralPath $destino) {
    Remove-Item -LiteralPath $destino -Force
}

$archivosFuente = @(
    'extension.js',
    'cliente.js',
    'vista.js',
    'estilos.css',
    'package.json',
    'README.md',
    'LICENSE.txt'
)

$entrada = [IO.Compression.ZipFile]::OpenRead($origen)
$salida = [IO.Compression.ZipFile]::Open($destino, [IO.Compression.ZipArchiveMode]::Create)
try {
    foreach ($archivo in $entrada.Entries) {
        $nuevo = $salida.CreateEntry($archivo.FullName, [IO.Compression.CompressionLevel]::Optimal)
        $flujo_nuevo = $nuevo.Open()
        try {
            if ($archivo.FullName -eq 'extension.vsixmanifest') {
                $lector = [IO.StreamReader]::new($archivo.Open())
                try {
                    $texto = $lector.ReadToEnd()
                    $texto = [regex]::Replace($texto, '(<Identity\b[^>]*\bVersion=")[^"]+(")', "`${1}$Version`${2}")
                } finally { $lector.Dispose() }
                $bytes = [Text.Encoding]::UTF8.GetBytes($texto)
                $flujo_nuevo.Write($bytes, 0, $bytes.Length)
            } elseif ($archivo.FullName -match '^extension/([^/]+)$' -and ($archivosFuente -contains $Matches[1])) {
                $ruta_fuente = Join-Path $carpeta $Matches[1]
                $bytes = [IO.File]::ReadAllBytes($ruta_fuente)
                $flujo_nuevo.Write($bytes, 0, $bytes.Length)
            } else {
                $flujo_viejo = $archivo.Open()
                try { $flujo_viejo.CopyTo($flujo_nuevo) }
                finally { $flujo_viejo.Dispose() }
            }
        } finally { $flujo_nuevo.Dispose() }
    }
} finally {
    $salida.Dispose()
    $entrada.Dispose()
}
Write-Host "Paquete creado: $destino"
