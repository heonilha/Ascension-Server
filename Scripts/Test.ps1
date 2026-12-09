# Run every automated check against the Rust server (rust\target\release\ascension-server.exe):
# C++ unit tests (terrain, monsters), golden records, "cargo test" (Rust unit + match tests), and C++ bot scenarios
# against two private test servers.
# Golden records: the C++ tools write them (movement; collision map + monsters) and they must equal the committed
# ones; "cargo test" then checks that the Rust crates reproduce them bit for bit.
# Server A (-Port): practice rooms are empty except for a timed slam pattern, and matches have no monsters and never
#   start (they stay in Waiting), so dodge timing checks stay exact.
# Server B (-Port + 1): practice rooms have server monsters (spawning, chasing, attacking).
#   .\Scripts\Test.ps1               # builds first, prints one PASS/FAIL line per scenario (about 50 s)
#   .\Scripts\Test.ps1 -NoBuild
#   .\Scripts\Test.ps1 -UpdateGolden # after changing movement or game rules on purpose: rewrite the committed records
# Logs: build\windows\test-logs\<scenario>.log and server.log. Exit code 1 if anything failed.
# Scenarios run in parallel, each in its own rooms (distinct --team-base).
param(
    [int]$Port = 17777,
    [switch]$NoBuild,
    [switch]$UpdateGolden
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) { throw 'cargo not found: install Rust from https://rustup.rs' }
if (-not $NoBuild) { & (Join-Path $PSScriptRoot 'Build.ps1') }
$bin = Join-Path $root 'build\windows\bin'
$logs = Join-Path $root 'build\windows\test-logs'
New-Item -ItemType Directory -Force $logs | Out-Null
Get-ChildItem $logs | Remove-Item -Recurse -Force # empty it, but keep the folder (a terminal may be sitting in it)

$scenarios = [ordered]@{
    # movement (server authoritative, prediction must match)
    'move_teams'      = '--bots 7 --seconds 5 --team-base 100'
    'room_full'       = '--bots 4 --team-size 4 --team-base 200'
    'move_speedhack'  = '--bots 3 --cheat --team-base 300'
    'move_dodge_spam' = '--mode match --bots 6 --burst --seconds 12 --team-base 400' # v14: 회피 재사용 5초라 12초, 무적이 없어 연습 방 내려찍기에 죽으므로 매치 대기실에서
    'move_wall'       = '--bots 1 --wall --seconds 6 --team-base 500'
    'move_lat100'     = '--bots 3 --seconds 6 --latency 100 --team-base 600'
    'move_lat300'     = '--bots 3 --seconds 6 --latency 300 --team-base 700'
    # dodge judgement, practice room (server slam pattern) at one-way latencies
    'practice_dodge_L0'    = '--dodge-test --bots 1 --seconds 14 --latency 0 --team-base 1000'
    'practice_dodge_L40'   = '--dodge-test --bots 1 --seconds 14 --latency 40 --team-base 1001'
    'practice_dodge_L100'  = '--dodge-test --bots 1 --seconds 14 --latency 100 --team-base 1002'
    'practice_dodge_L150'  = '--dodge-test --bots 1 --seconds 14 --latency 150 --team-base 1003'
    'practice_dodge_L300'  = '--dodge-test --bots 1 --seconds 14 --latency 300 --team-base 1004'
    'practice_stamp_cheat' = '--dodge-test --dodge-cheat --bots 1 --seconds 16 --team-base 1005'
    'practice_rtt_lie'     = '--dodge-test --dodge-cheat --rtt-lie 2000 --bots 1 --seconds 16 --team-base 1006'
    # dodge judgement, match (bot 0 attacks bot 1, different teams)
    'match_dodge_L0'    = '--mode match --dodge-test --bots 2 --team-size 2 --seconds 26 --latency 0 --team-base 1100'
    'match_dodge_L50'   = '--mode match --dodge-test --bots 2 --team-size 2 --seconds 26 --latency 50 --team-base 1101'
    'match_dodge_L100'  = '--mode match --dodge-test --bots 2 --team-size 2 --seconds 26 --latency 100 --team-base 1102'
    'match_dodge_L150'  = '--mode match --dodge-test --bots 2 --team-size 2 --seconds 26 --latency 150 --team-base 1103'
    'match_stamp_cheat' = '--mode match --dodge-test --dodge-cheat --bots 2 --team-size 2 --seconds 16 --team-base 1104'
    'match_rtt_lie'     = '--mode match --dodge-test --dodge-cheat --rtt-lie 2000 --bots 2 --team-size 2 --seconds 16 --team-base 1105'
}
# Monster scenarios run against server B.
$monsterScenarios = [ordered]@{
    'mon_hunt'        = '--hunt --bots 1 --seconds 20 --team-base 2000'
    'mon_team_watch'  = '--monsters --bots 3 --seconds 20 --team-base 2100'
    'mon_wave_cheat'  = '--wave-cheat --bots 1 --seconds 12 --team-base 2200'
    'mon_cap_48'      = '--monsters --expect-cap --bots 2 --team-size 2 --seconds 40 --team-base 2300'
    'mon_hunt_lat150' = '--hunt --bots 1 --seconds 20 --latency 150 --team-base 2400'
}

$serverExe = Join-Path $root 'rust\target\release\ascension-server.exe'
if (-not $NoBuild) {
    $manifest = Join-Path $root 'rust\Cargo.toml'
    $buildLog = Join-Path $logs 'rust_build.log'
    cmd /c "cargo build --release -p asc-server --manifest-path `"$manifest`" > `"$buildLog`" 2>&1"
    if ($LASTEXITCODE -ne 0) { throw "Rust server build failed. See $buildLog" }
}
if (-not (Test-Path $serverExe)) { throw "Rust server not built: $serverExe" }
Write-Host "Server under test: $serverExe"

[Console]::OutputEncoding = [Text.Encoding]::UTF8 # unit test output is UTF-8
$failed = 0
Push-Location $root
try {
    & (Join-Path $bin 'ascension_terrain_test.exe') | Out-File -Encoding utf8 (Join-Path $logs 'terrain_test.log')
    $ok = $LASTEXITCODE -eq 0
    if (-not $ok) { $failed++ }
    Write-Host ('{0,-18} {1}' -f 'terrain_test', $(if ($ok) { 'PASS' } else { 'FAIL' }))
    & (Join-Path $bin 'ascension_monster_test.exe') | Out-File -Encoding utf8 (Join-Path $logs 'monster_test.log')
    $ok = $LASTEXITCODE -eq 0
    if (-not $ok) { $failed++ }
    Write-Host ('{0,-18} {1}' -f 'monster_test', $(if ($ok) { 'PASS' } else { 'FAIL' }))

    # Golden records: what the C++ build computes now must equal the committed record the Rust tests compare against.
    $goldens = [ordered]@{
        'movement_golden' = 'rust\crates\movement\tests\golden\movement_v8.txt' # shared movement header (FFI)
        'game_golden'     = 'rust\crates\game\tests\golden\game_v8.txt'         # collision map + monsters (ported to Rust)
    }
    foreach ($name in $goldens.Keys) {
        $goldenFile = Join-Path $root $goldens[$name]
        $goldenNow = Join-Path $logs "$name.txt"
        & (Join-Path $bin "ascension_$name.exe") 'data\CombatLab.txt' $goldenNow
        $ok = $LASTEXITCODE -eq 0
        if ($ok -and $UpdateGolden) { Copy-Item $goldenNow $goldenFile -Force }
        $ok = $ok -and (((Get-Content $goldenNow -Raw) -replace "`r`n", "`n") -ceq ((Get-Content $goldenFile -Raw) -replace "`r`n", "`n"))
        if (-not $ok) { $failed++ }
        Write-Host ('{0,-18} {1}' -f $name, $(if ($ok) { 'PASS' } else { 'FAIL' }))
    }

    $extraChecks = 3 + $goldens.Count
    $manifest = Join-Path $root 'rust\Cargo.toml'
    $rustLog = Join-Path $logs 'rust_tests.log'
    cmd /c "cargo test --workspace --manifest-path `"$manifest`" > `"$rustLog`" 2>&1"
    $ok = $LASTEXITCODE -eq 0
    if (-not $ok) { $failed++ }
    Write-Host ('{0,-18} {1}' -f 'rust_tests', $(if ($ok) { 'PASS' } else { 'FAIL' }))

    $server = Start-Process -FilePath $serverExe -ArgumentList "--port $Port --threads 4 --practice-monsters 0 --practice-slam-ms 1500 --match-monsters 0 --match-start-teams 99 --match-base-radius 4000 --rift 1 --traits 1" `
        -RedirectStandardOutput (Join-Path $logs 'server.log') -RedirectStandardError (Join-Path $logs 'server.err.log') -PassThru -NoNewWindow
    $monsterPort = $Port + 1
    $monsterServer = Start-Process -FilePath $serverExe -ArgumentList "--port $monsterPort --threads 4 --practice-camps 0 --rift 1 --traits 1" `
        -RedirectStandardOutput (Join-Path $logs 'server_monsters.log') -RedirectStandardError (Join-Path $logs 'server_monsters.err.log') -PassThru -NoNewWindow
    Start-Sleep -Milliseconds 700
    if ($server.HasExited -or $monsterServer.HasExited) { throw "Test server did not start (port $Port or $monsterPort busy?). See $logs" }

    $running = @()
    $all = @()
    foreach ($name in $scenarios.Keys) { $all += [pscustomobject]@{ Name = $name; Arguments = "--port $Port $($scenarios[$name])" } }
    foreach ($name in $monsterScenarios.Keys) { $all += [pscustomobject]@{ Name = $name; Arguments = "--port $monsterPort $($monsterScenarios[$name])" } }
    foreach ($scenario in $all) {
        $name = $scenario.Name
        $p = Start-Process -FilePath (Join-Path $bin 'ascension_bot.exe') -ArgumentList $scenario.Arguments `
            -RedirectStandardOutput (Join-Path $logs "$name.log") -RedirectStandardError (Join-Path $logs "$name.err.log") -PassThru -NoNewWindow
        $null = $p.Handle # keep the handle so ExitCode stays readable after exit
        $running += [pscustomobject]@{ Name = $name; Process = $p }
    }
    foreach ($item in $running) {
        if (-not $item.Process.WaitForExit(120000)) { $item.Process.Kill() }
        $ok = $item.Process.HasExited -and $item.Process.ExitCode -eq 0
        if (-not $ok) { $failed++ }
        Write-Host ('{0,-18} {1}' -f $item.Name, $(if ($ok) { 'PASS' } else { 'FAIL' }))
    }
}
finally {
    if ($server -and -not $server.HasExited) { Stop-Process -Id $server.Id -Force }
    if ($monsterServer -and -not $monsterServer.HasExited) { Stop-Process -Id $monsterServer.Id -Force }
    Pop-Location
    Get-ChildItem $logs -Filter '*.err.log' | Where-Object { $_.Length -eq 0 } | Remove-Item
}
if ($failed -gt 0) { Write-Host "$failed FAILED. Logs: $logs"; exit 1 }
Write-Host "ALL PASS ($($scenarios.Count + $monsterScenarios.Count + $extraChecks) checks). Logs: $logs"
