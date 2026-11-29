<#
  Exercise an actual Windows x64 GridCraft MSI and GUI on a disposable
  GitHub-hosted runner. Never run this install test on a user's PC.
#>
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_OS -ne 'Windows' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted') {
  throw 'Windows preview integration tests require a disposable GitHub-hosted Windows runner'
}
$Root = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$Dist = Join-Path $Root 'dist\release'
$Msi = (Get-ChildItem (Join-Path $Dist '*.msi') | Select-Object -First 1).FullName
$Zip = (Get-ChildItem (Join-Path $Dist '*portable.zip') | Select-Object -First 1).FullName
$Tmp = Join-Path $env:RUNNER_TEMP 'gridcraft-windows-smoke'
New-Item -ItemType Directory -Force -Path $Tmp | Out-Null
$Bin = Join-Path $Root 'target\x86_64-pc-windows-msvc\release'
$Cli = Join-Path $Bin 'gridcraft-cli.exe'
$Gui = Join-Path $Bin 'gridcraft.exe'

function Verify-Exit([string] $Description) {
  if ($LASTEXITCODE -ne 0) { throw "$Description failed: exit code $LASTEXITCODE" }
}

# A portable build must contain both user-facing desktop and CLI executables.
$Extract = Join-Path $Tmp 'portable'
Expand-Archive -LiteralPath $Zip -DestinationPath $Extract -Force
foreach ($exe in 'gridcraft.exe','gridcraft-cli.exe') {
  $found = Get-ChildItem -Path $Extract -Recurse -Filter $exe
  if (-not $found) { throw "Portable ZIP did not contain $exe" }
}

# GUI-subsystem executables do not reliably update PowerShell LASTEXITCODE.
# Query the actual process result so the smoke test cannot fail falsely.
$versionProcess = Start-Process -FilePath $Gui -ArgumentList '--version' -Wait -PassThru
if ($versionProcess.ExitCode -ne 0) { throw "Windows GUI --version failed: $($versionProcess.ExitCode)" }
& $Cli --version
Verify-Exit 'Windows CLI --version'

# A real Windows executable writes and reopens an Excel spreadsheet.
$Workbook = Join-Path $Tmp 'windows-roundtrip.xlsx'
& $Cli run --cmd 'cell.set={"cell":"A1","input":"Windows"}' --cmd 'cell.set={"cell":"B1","input":"=2+3"}' --out $Workbook
Verify-Exit 'Create XLSX'
if (-not (Test-Path $Workbook)) { throw 'XLSX roundtrip file not created' }
& $Cli info $Workbook
Verify-Exit 'Reopen XLSX'
$Read = (& $Cli cat $Workbook --range A1:B1 --csv) | Out-String
Verify-Exit 'Read XLSX contents'
if ($Read -notmatch 'Windows') { throw "Wrong Excel cell values: $Read" }
Write-Host "OK Excel import/export on Windows: $($Read.Trim())"

# Check the actual installed MSI, not just generated artifacts.
$Log = Join-Path $Tmp 'msi-install.log'
$installArgs = @('/i', ('"' + $Msi + '"'), '/qn', '/norestart', '/l*v', ('"' + $Log + '"'))
$installed = Start-Process msiexec.exe -ArgumentList $installArgs -Wait -PassThru
if ($installed.ExitCode -ne 0) {
  if (Test-Path $Log) { Get-Content -Path $Log -Tail 75 }
  throw "Windows Installer failed: $($installed.ExitCode)"
}
$InstallDir = Join-Path $env:ProgramFiles 'GridCraft'
$InstalledGui = Join-Path $InstallDir 'gridcraft.exe'
$InstalledCli = Join-Path $InstallDir 'gridcraft-cli.exe'
foreach ($exe in @($InstalledGui, $InstalledCli)) {
  if (-not (Test-Path $exe)) { throw "MSI did not install $exe" }
}
$association = (Get-Item 'Registry::HKEY_LOCAL_MACHINE\SOFTWARE\Classes\GridCraft.Workbook\shell\open\command').GetValue('')
if ($association -notmatch 'gridcraft.exe') { throw "Missing Windows Excel Open With registration: $association" }
& $InstalledCli --version
Verify-Exit 'Installed Windows CLI'
Write-Host 'OK Windows MSI installation and Excel Open With handler'

# Launch the installed native GUI and drive the real event loop through its
# loopback control channel. If GPU initialization fails, this step fails.
$env:GRIDCRAFT_NO_PREFS = '1'
$env:WGPU_BACKEND = 'dx12'
$port = '17864'
$Process = Start-Process -FilePath $InstalledGui -ArgumentList @('--control', $port) -PassThru
try {
  $connected = $false
  for ($attempt=0; $attempt -lt 35; $attempt++) {
    if ($Process.HasExited) { throw "GridCraft exited before its Windows window was ready ($($Process.ExitCode))" }
    Start-Sleep -Seconds 1
    $client = [System.Net.Sockets.TcpClient]::new()
    try {
      $async = $client.BeginConnect('127.0.0.1', [int]$port, $null, $null)
      if ($async.AsyncWaitHandle.WaitOne(400)) {
        $client.EndConnect($async)
        $connected = $true
        break
      }
    } catch { } finally { $client.Dispose() }
  }
  if (-not $connected) { throw 'Windows desktop app never became responsive on the local control port' }
  $response = (& $InstalledCli send $port document.inspect '{}') | Out-String
  Verify-Exit 'Windows desktop control inspection'
  if ($response -notmatch 'sheets') { throw "Windows desktop did not return workbook data: $response" }
  Write-Host 'OK Windows GUI launch with DirectX 12 and workbook inspection'
} finally {
  if (-not $Process.HasExited) { Stop-Process -Id $Process.Id -Force -ErrorAction SilentlyContinue }
}

$artifacts = Get-ChildItem $Dist -File | Where-Object { $_.Extension -in '.msi','.zip' }
$report = @("source_commit=$env:GITHUB_SHA", 'platform=Windows x64', 'signing=unsigned test build')
foreach ($a in $artifacts) {
  $sha = (Get-FileHash $a.FullName -Algorithm SHA256).Hash
  $report += "$($a.Name) SHA256=$sha"
}
$report | Out-File (Join-Path $Dist 'BUILD-INFO.txt') -Encoding utf8
$report | ForEach-Object { Write-Host $_ }
