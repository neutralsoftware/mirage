# Builds target\Mirage and target\Mirage-Windows.zip. Runs on Windows with the MSVC build tools
# and the Windows SDK, whose fxc.exe compiles the shaders.
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
Set-Location (Join-Path $PSScriptRoot '..')

if (-not (Get-Command fxc.exe -ErrorAction SilentlyContinue)) {
    $arch = if ($env:PROCESSOR_ARCHITECTURE -eq 'ARM64') { 'arm64' } else { 'x64' }
    $fxc = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\*\$arch\fxc.exe" |
        Sort-Object FullName | Select-Object -Last 1
    if (-not $fxc) { throw 'fxc.exe was not found. Install the Windows SDK.' }
    $env:PATH = "$($fxc.DirectoryName);$env:PATH"
}

cargo build --release --locked -p mirage-app -p mirage-mcp
if ($LASTEXITCODE -ne 0) { throw 'The build failed.' }

$out = 'target\Mirage'
if (Test-Path $out) { Remove-Item -Recurse -Force $out }
New-Item -ItemType Directory $out | Out-Null
Copy-Item target\release\mirage-app.exe "$out\Mirage.exe"
Copy-Item target\release\mirage-mcp.exe $out
Copy-Item crates\mirage-app\assets\fonts\OFL.txt $out
(Get-Content -Raw -Encoding utf8 docs\getting-started.md) -replace '\bCmd ', 'Ctrl ' |
    Set-Content -Encoding utf8 "$out\getting-started.md"
Compress-Archive -Force "$out\*" target\Mirage-Windows.zip
Write-Host 'Built target\Mirage-Windows.zip'
