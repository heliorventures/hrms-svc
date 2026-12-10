<# Synthetic data only. No repository .env or production configuration is loaded. #>
param([string]$PostgresBin)
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..')).Path
$container = 'hrms-department-test-' + [guid]::NewGuid().ToString('N')
$created = $false
$previous = [Environment]::GetEnvironmentVariable('DEPARTMENT_TEST_DATABASE_URL', 'Process')
$previousIndex = [Environment]::GetEnvironmentVariable('DEPARTMENT_INDEX_SQL_FILE', 'Process')
$fixtureDirectory = $null
$nativeStarted = $false
function Assert-Exit([string]$Action) {
    if ($LASTEXITCODE -ne 0) { throw "$Action failed (exit $LASTEXITCODE)" }
}
function Invoke-OwnedPgControl([string]$Operation) {
    $controlArguments = @('-D', ('"' + (Join-Path $fixtureDirectory 'data') + '"'))
    if ($Operation -eq 'start') {
        $controlArguments += @('-l', ('"' + (Join-Path $fixtureDirectory 'postgres.log') + '"'), '-o', ('"-h 127.0.0.1 -p ' + $fixturePort + ' -F"'), '-w', 'start')
    } else {
        $controlArguments += @('-m', 'immediate', '-w', 'stop')
    }
    # Windows child servers must not inherit the automation shell's output pipe.
    $control = Start-Process -FilePath (Join-Path $PostgresBin 'pg_ctl.exe') -ArgumentList $controlArguments -WindowStyle Hidden -PassThru -RedirectStandardOutput (Join-Path $fixtureDirectory ('control-' + $Operation + '.out')) -RedirectStandardError (Join-Path $fixtureDirectory ('control-' + $Operation + '.err'))
    # Cache the process handle before a fast exit so ExitCode stays available.
    $null = $control.Handle
    if (-not $control.WaitForExit(60000)) { throw "Owned PostgreSQL $Operation timed out" }
    if ($control.ExitCode -ne 0) { throw "Owned PostgreSQL $Operation failed; see fixture control log" }
}
try {
    $indexPath = Join-Path (Split-Path $root -Parent) 'hrms-database/changelog/migrations/0135_department_management/department_code_index.sql'
    $env:DEPARTMENT_INDEX_SQL_FILE = (Resolve-Path -LiteralPath $indexPath).Path
    if ($PostgresBin) {
        $PostgresBin = (Resolve-Path -LiteralPath $PostgresBin).Path
        $fixtureBase = Join-Path (Split-Path $root -Parent) '.codex-tmp'
        $fixtureDirectory = Join-Path $fixtureBase ('departments-native-' + [guid]::NewGuid().ToString('N'))
        New-Item -ItemType Directory -Path $fixtureDirectory | Out-Null
        $dataDirectory = Join-Path $fixtureDirectory 'data'
        & (Join-Path $PostgresBin 'initdb.exe') -D $dataDirectory -U department_fixture --auth=trust --encoding=UTF8 --no-locale --no-sync | Out-Null
        Assert-Exit 'Initialize owned PostgreSQL fixture'
        $listener = [System.Net.Sockets.TcpListener]::new([System.Net.IPAddress]::Loopback, 0)
        $listener.Start()
        $fixturePort = $listener.LocalEndpoint.Port
        $listener.Stop()
        Invoke-OwnedPgControl 'start'
        $nativeStarted = $true
        & (Join-Path $PostgresBin 'createdb.exe') -h 127.0.0.1 -p $fixturePort -U department_fixture department_regression
        Assert-Exit 'Create owned regression database'
    } else {
    docker run --pull=never --rm --detach --name $container --memory 256m --cpus 1 -p 127.0.0.1::5432 -e POSTGRES_USER=department_fixture -e POSTGRES_PASSWORD=department_fixture -e POSTGRES_DB=department_regression postgres:16-alpine
    Assert-Exit 'Start disposable PostgreSQL'
    $created = $true
    $ready = $false
    for ($attempt = 0; $attempt -lt 60; $attempt++) {
        docker exec $container pg_isready -U department_fixture -d department_regression | Out-Null
        if ($LASTEXITCODE -eq 0) { $ready = $true; break }
        Start-Sleep -Milliseconds 500
    }
    if (-not $ready) { throw 'Disposable PostgreSQL readiness timed out' }
    $binding = (docker port $container 5432/tcp).Trim()
    Assert-Exit 'Read fixture endpoint'
    if ($binding -notmatch '^127\.0\.0\.1:(\d+)$') { throw 'Refused non-loopback test endpoint' }
        $fixturePort = $Matches[1]
    }
    $env:DEPARTMENT_TEST_DATABASE_URL = "postgresql://department_fixture:department_fixture@127.0.0.1:$fixturePort/department_regression"
    Push-Location $root
    try {
        cargo test --offline -p kabipay-employee --test departments -- --ignored --test-threads=1
        Assert-Exit 'Department PostgreSQL regression tests'
    } finally { Pop-Location }
} finally {
    [Environment]::SetEnvironmentVariable('DEPARTMENT_TEST_DATABASE_URL', $previous, 'Process')
    [Environment]::SetEnvironmentVariable('DEPARTMENT_INDEX_SQL_FILE', $previousIndex, 'Process')
    if ($fixtureDirectory -and ($nativeStarted -or (Test-Path -LiteralPath (Join-Path $fixtureDirectory 'data/postmaster.pid')))) {
        Invoke-OwnedPgControl 'stop'
    }
    if ($fixtureDirectory) {
        $resolvedFixture = (Resolve-Path -LiteralPath $fixtureDirectory).Path
        $expectedBase = [System.IO.Path]::GetFullPath((Join-Path (Split-Path $root -Parent) '.codex-tmp'))
        if ((Split-Path $resolvedFixture -Parent) -ne $expectedBase -or
            (Split-Path $resolvedFixture -Leaf) -notmatch '^departments-native-[a-f0-9]{32}$') {
            throw 'Owned fixture cleanup path guard failed'
        }
        Remove-Item -LiteralPath $resolvedFixture -Recurse -Force
    }
    if ($created) {
        if ($container -notmatch '^hrms-department-test-[a-f0-9]{32}$') { throw 'Owned container cleanup guard failed' }
        docker stop $container | Out-Null
        Assert-Exit 'Remove owned fixture container'
    }
}
