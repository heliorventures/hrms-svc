param([string]$Workspace = (Split-Path (Split-Path $PSScriptRoot -Parent) -Parent))
$ErrorActionPreference = 'Stop'
$workspacePath = [IO.Path]::GetFullPath($Workspace)
if ($workspacePath -ne 'D:\work\heliorventures') { throw 'Unexpected fixture workspace' }
$pgBin = 'C:\Program Files\PostgreSQL\17\bin'
foreach ($binary in @('initdb.exe', 'pg_ctl.exe', 'createdb.exe', 'psql.exe')) {
    if (!(Test-Path -LiteralPath (Join-Path $pgBin $binary))) { throw "Missing local test executable: $binary" }
}
$fixtureId = [guid]::NewGuid().ToString('N')
$fixtureRoot = Join-Path $workspacePath ".codex-tmp\controls-fixture-$fixtureId"
$allowedRoot = [IO.Path]::GetFullPath((Join-Path $workspacePath '.codex-tmp')) + '\'
if (![IO.Path]::GetFullPath($fixtureRoot).StartsWith($allowedRoot, [StringComparison]::OrdinalIgnoreCase)) {
    throw 'Fixture target escaped workspace'
}
if (Test-Path -LiteralPath $fixtureRoot) { throw 'Fresh fixture target already exists' }
[IO.Directory]::CreateDirectory($fixtureRoot) | Out-Null
$listener = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, 0)
$listener.Start()
$fixturePort = $listener.LocalEndpoint.Port
$listener.Stop()
$dataPath = Join-Path $fixtureRoot 'data'
& (Join-Path $pgBin 'initdb.exe') -D $dataPath -U controls_fixture --auth=trust --encoding=UTF8 --locale=C
if ($LASTEXITCODE -ne 0) { throw 'Owned fixture initialization failed' }
# Detached postgres must not inherit the tool's native output pipeline. Retain
# the process handle before waiting so Windows exposes the completed exit code.
$startArguments = @('-D', ('"' + $dataPath + '"'), '-l', ('"' + (Join-Path $fixtureRoot 'postgres.log') + '"'), '-o', ('"-h 127.0.0.1 -p ' + $fixturePort + '"'), '-w', 'start')
$starter = Start-Process -FilePath (Join-Path $pgBin 'pg_ctl.exe') -ArgumentList $startArguments -WindowStyle Hidden -PassThru -RedirectStandardOutput (Join-Path $fixtureRoot 'pg-start.stdout.log') -RedirectStandardError (Join-Path $fixtureRoot 'pg-start.stderr.log')
$null = $starter.Handle
if (-not $starter.WaitForExit(30000)) { throw 'Owned fixture startup timed out; preserve evidence and verify its server identity before further action' }
$starter.Refresh()
if ($starter.ExitCode -ne 0) { throw 'Owned fixture startup failed; preserve evidence' }
$actualData = & (Join-Path $pgBin 'psql.exe') -X -w -q -At -v ON_ERROR_STOP=1 -h 127.0.0.1 -p $fixturePort -U controls_fixture -d postgres -c 'SHOW data_directory'
if ($LASTEXITCODE -ne 0 -or [IO.Path]::GetFullPath(($actualData | Select-Object -First 1).Trim()) -ne [IO.Path]::GetFullPath($dataPath)) { throw 'Connected fixture data directory differs from the owned target' }
$actualIdentity = & (Join-Path $pgBin 'psql.exe') -X -w -q -At -v ON_ERROR_STOP=1 -h 127.0.0.1 -p $fixturePort -U controls_fixture -d postgres -c "SELECT current_user||'|'||host(inet_server_addr())||'|'||inet_server_port()"
if ($LASTEXITCODE -ne 0 -or ($actualIdentity | Select-Object -First 1).Trim() -ne "controls_fixture|127.0.0.1|$fixturePort") { throw 'Connected fixture identity differs from the owned target' }
$domains = @{}
foreach ($domain in @('auth', 'employee', 'payroll', 'leave', 'migration')) {
    $databaseName = "hrms_controls_${domain}_$($fixtureId.Substring(0, 12))"
    & (Join-Path $pgBin 'createdb.exe') -h 127.0.0.1 -p $fixturePort -U controls_fixture $databaseName
    if ($LASTEXITCODE -ne 0) { throw "Owned fixture database creation failed: $domain" }
    $domains[$domain] = $databaseName
}
$manifest = [ordered]@{
    kind = 'owned-local-controls-fixture-v1'
    fixtureId = $fixtureId
    root = $fixtureRoot
    data = $dataPath
    host = '127.0.0.1'
    port = $fixturePort
    user = 'controls_fixture'
    databases = $domains
}
$manifestPath = Join-Path $fixtureRoot 'manifest.json'
$manifest | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath $manifestPath -Encoding UTF8
Write-Output "Owned disposable fixture manifest: $manifestPath"
Write-Output 'Only use databases named in this manifest; never substitute a tenant URL.'
