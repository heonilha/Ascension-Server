# Tower of Rivals (ToR_Mood) PvP arena server. Ctrl+C stops it.
#   .\Scripts\RunTorArena.ps1                    # port 7777, teams start 12 m apart, start when 2 teams joined
#   .\Scripts\RunTorArena.ps1 -StartTeams 1      # start alone (one client test)
#   .\Scripts\RunTorArena.ps1 -BaseRadius 900    # teams start farther apart
#   .\Scripts\RunTorArena.ps1 -Map none          # no server terrain (clients must then use RunOnline.ps1 -Map none)
# Terrain: data/ToR_ForestHill_Play.txt, exported from the client repo (tools/ExportCollision.ps1 -ServerRepo <this repo>).
# The client must load the same file (RunOnline.ps1 -Map, default) or prediction jumps near walls.
# Monsters: ToR minions (--tor-ranged N minions on a 3 m ring at the map centre; every third one ranged, the rest melee;
#   they only fight after being hit; each respawns 30 s after it dies; -Ranged 0 = none). 12.17 default 6.
# Boss: -Boss N (--tor-boss, the demo elite: punches + 1.3 s ground-circle smash; 15 m north of the centre, respawns 30 s after death). Default 1.
# Deaths respawn at the team's start position (--respawn-at-base 1).
# Zone (circle) radii at round 1-4 start. 12.16: same as the client's solo round (52m start, 13m) so the server zone is the one storm players see: 52m -> 30m -> 13m -> 5m -> 0.
# Players push each other apart (--player-collision 1); dodging passes through.
# v26: ToR greatsword actions are judged on the server with the demo numbers (--tor-skills 1, HP 2100).
# Teammates on other PCs connect to <this PC's IPv4>:7777 (open the firewall once, see RunServer.ps1).
param(
    [int]$Port = 7777,
    [int]$StartTeams = 2,
    [int]$BaseRadius = 600,
    [double]$TimeScale = 1.0,
    [string]$Map = 'data/ToR_ForestHill_Play.txt',
    [string]$ZoneRadii = '5200,3000,1300,500',
    [int]$Ranged = 6,
    [int]$Boss = 1,
    # Start level on the ToR curve (design 5-4, max 18). 11 = current demo (all skills open); 1 = as designed.
    [int]$StartLevel = 11,
    # XP multiplier (tests: 4 = one ranged minion takes level 11 to 12)
    [double]$XpScale = 1.0,
    [switch]$NoBuild
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
if (-not $NoBuild) {
    & cargo build --release -p asc-server --manifest-path (Join-Path $root 'rust\Cargo.toml')
    if ($LASTEXITCODE -ne 0) { throw 'Rust server build failed.' }
}
$exe = Join-Path $root 'rust\target\release\ascension-server.exe'
if (-not (Test-Path $exe)) { throw "Server not built: $exe" }
$inv = [Globalization.CultureInfo]::InvariantCulture
if ($Map -ne 'none' -and -not (Test-Path (Join-Path $root $Map)) -and -not (Test-Path $Map)) { throw "Collision file not found: $Map (export it from the client repo or use -Map none)" }
$serverArgs = @('--port', $Port, '--map', $Map, '--match-monsters', 0, '--practice-monsters', 0,
    '--match-start-teams', $StartTeams, '--match-base-radius', $BaseRadius, '--respawn-at-base', 1, '--tor-skills', 1, '--player-collision', 1, '--zone-radii', $ZoneRadii, '--tor-ranged', $Ranged, '--tor-boss', $Boss, '--start-level', $StartLevel, '--match-xp-scale', $XpScale.ToString($inv),
    '--match-time-scale', $TimeScale.ToString($inv))
[Console]::OutputEncoding = [Text.Encoding]::UTF8
Push-Location $root
try { & $exe @serverArgs }
finally { Pop-Location }
