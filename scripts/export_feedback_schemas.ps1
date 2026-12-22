param(
    [string]$OutputDirectory = (Join-Path (Split-Path $PSScriptRoot -Parent) '..\.codex-tmp\feedback-source-schemas'),
    [ValidateRange(1, 2)][int]$BuildJobs = 1
)
$ErrorActionPreference = 'Stop'
$feedbackServiceRoot = Split-Path $PSScriptRoot -Parent
$feedbackOutput = [IO.Path]::GetFullPath($OutputDirectory)
[IO.Directory]::CreateDirectory($feedbackOutput) | Out-Null
$feedbackManifestPath = Join-Path $feedbackOutput 'manifest.json'
# A failed rerun must never leave a previously completed manifest consumable.
[IO.File]::WriteAllText($feedbackManifestPath, '{"status":"incomplete"}', [Text.UTF8Encoding]::new($false))
$feedbackDomains = @(
    'employee', 'leave', 'attendance', 'payroll', 'assets', 'benefits', 'expense',
    'notification', 'performance', 'analytics', 'organization',
    'ops', 'tax', 'recruitment', 'lms', 'succession', 'compensation', 'grievance', 'workflow', 'survey'
)
$feedbackEntries = @()
Push-Location $feedbackServiceRoot
try {
    # Compile one explicit target set. Separate Cargo invocations can repeatedly
    # rebuild the same dependency graph with different unified feature sets.
    # Unique example names avoid output collisions; a single job limits memory.
    $feedbackBuildArguments = @('build', '--offline', '--jobs', "$BuildJobs", '--target-dir', (Join-Path $feedbackServiceRoot 'target'))
    foreach ($feedbackDomain in $feedbackDomains) {
        $feedbackBuildArguments += @('--package', "kabipay-$feedbackDomain", '--example', "export_${feedbackDomain}_schema")
    }
    # Windows PowerShell 5 can treat ordinary native stderr (Cargo progress)
    # as a terminating error when this script's output is redirected. Trust
    # Cargo's exit code while retaining all diagnostics in the caller's log.
    $feedbackPreviousErrorAction = $ErrorActionPreference
    try {
        $ErrorActionPreference = 'Continue'
        & cargo @feedbackBuildArguments
        $feedbackBuildExitCode = $LASTEXITCODE
    } finally { $ErrorActionPreference = $feedbackPreviousErrorAction }
    if ($feedbackBuildExitCode -ne 0) { throw 'Source-schema exporter build failed; manifest remains incomplete.' }
    foreach ($feedbackDomain in $feedbackDomains) {
        $feedbackExample = "export_${feedbackDomain}_schema"
        $feedbackExecutable = Join-Path $feedbackServiceRoot "target\debug\examples\$feedbackExample.exe"
        if (!(Test-Path -LiteralPath $feedbackExecutable -PathType Leaf)) { throw "Missing built schema exporter: $feedbackDomain" }
        $feedbackSDL = & $feedbackExecutable
        if ($LASTEXITCODE -ne 0) { throw "Schema export failed for $feedbackDomain" }
        if (-not ($feedbackSDL -join "`n").Trim()) { throw "Schema export was empty for $feedbackDomain" }
        $feedbackDestination = Join-Path $feedbackOutput "$feedbackDomain.graphql"
        [IO.File]::WriteAllText($feedbackDestination, ($feedbackSDL -join "`n"), [Text.UTF8Encoding]::new($false))
        $feedbackEntries += [pscustomobject]@{name=$feedbackDomain; file="$feedbackDomain.graphql"; sha256=(Get-FileHash -LiteralPath $feedbackDestination -Algorithm SHA256).Hash.ToLowerInvariant()}
        Write-Output "Exported $feedbackDomain schema"
    }
    $feedbackManifest = [pscustomobject]@{generatedAt=[DateTime]::UtcNow.ToString('o'); schemas=$feedbackEntries}
    [IO.File]::WriteAllText($feedbackManifestPath, ($feedbackManifest | ConvertTo-Json -Depth 5), [Text.UTF8Encoding]::new($false))
} finally { Pop-Location }
