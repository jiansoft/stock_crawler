<#
.SYNOPSIS
    把 build.ps1 / build.bat 產出的 ARMv7 執行檔部署到 Raspberry Pi 3。

.DESCRIPTION
    對應手動流程：scp 到 /tmp → control.sh update → 驗證。

      1. 本機預檢：直接讀 ELF header 確認這是 32-bit little-endian ARM、
         hard-float（EF_ARM_ABI_FLOAT_HARD）、且沒有 PT_INTERP（musl 靜態連結）。
         這一步是刻意加的：target\ 底下同時躺著 arm64 與 Windows 的產物，
         build.sh 產出的 gnu target 也是動態連結，弄錯了要到 Pi 上才會發現。
      2. 遠端預檢：uname -m 必須是 armv7l，且 <RemoteBase>/control.sh 存在。
      3. scp 執行檔到 /tmp/stock_crawler_armv7（control.sh 的 move 用 uname -m
         反推檔名去 /tmp 找，名字不對只會安靜地跳過搬移然後啟動舊版），
         上傳後比對 sha256 才往下走。
      4. ssh 執行 control.sh update（stop → move → start）。
      5. 驗證：9001（gRPC）／9002（Data API）是否監聽、/api/v1/healthz 是否 200、
         今日 error log 與 nohup.out 的尾巴。healthz 會重試——Pi 3 剛啟動時
         第一個請求特別慢，單發逾時會誤判成失敗。healthz 通過後再以 stock_crawler .env 的金鑰
         （持股類端點用 DATA_API_PERSONAL_KEY）唯讀呼叫幾個實際查詢資料庫的端點（$SmokePaths），任一不是 200 視為失敗。

    這支腳本預設不建置。要連建置一起做，加 -Build（只建 armv7，不會順便建
    arm64 與 Windows；三個 target 都要請直接跑 build.ps1）。

    不同步 .env 與 app.json：Pi 上那兩份是手動維護的正式設定，與 repo 內的
    開發用版本刻意不同，蓋掉會直接把正式站的資料庫／憑證設定弄壞。

    回滾：control.sh 的 move 會把舊執行檔備份成 stock_crawler_armv7.<時間戳>
    並 chmod -x，改名回去、補回執行權限再 ./control.sh restart 即可
    （驗證失敗時腳本會把完整指令印出來）。

.PARAMETER Target
    SSH 目標，預設 pi@192.168.111.138。

.PARAMETER IdentityFile
    SSH 私鑰路徑，預設 $env:USERPROFILE\.ssh\138.key。

.PARAMETER SshPort
    SSH 連接埠，預設 22。

.PARAMETER Binary
    要部署的執行檔。預設先找 target\armv7-unknown-linux-musleabihf\release\stock_crawler_armv7，
    找不到再退回專案根目錄的 stock_crawler_armv7（control.sh docker_build 用的那份）。

.PARAMETER RemoteBase
    Pi 上的部署目錄，預設 /opt/stock_crawler。

.PARAMETER Build
    部署前先用 cargo zigbuild 建置 armv7-unknown-linux-musleabihf release。

.PARAMETER ZigPath
    搭配 -Build：指定這次建置用的 zig.exe（例如 PATH 上是開發版、要改用穩定版時）。
    只影響這次執行；未指定時用 PATH 上的 zig。建置前會先做 zig cc 預檢，並跳過
    cargo-zigbuild 的 python 查找（細節見 scripts\zigbuild-env.ps1）。

.PARAMETER StageOnly
    只上傳並比對 sha256，不執行 control.sh update（正式站不會被重啟）。
    用來驗證連線與檔案，或想自己挑時間再上線時使用。

.PARAMETER SkipVerify
    略過部署後的驗證（仍會重啟服務）。

.PARAMETER BackgroundWaitSeconds
    重啟前等待進行中背景工作（healthz 的 active_operations）歸零的上限秒數，預設 90；
    逾時照常部署。

.EXAMPLE
    .\scripts\deploy-armv7.ps1

.EXAMPLE
    .\scripts\deploy-armv7.ps1 -Build

.EXAMPLE
    .\scripts\deploy-armv7.ps1 -StageOnly

.EXAMPLE
    .\scripts\deploy-armv7.ps1 -Build -ZigPath D:\Runtime\zig\0.17.1\zig.exe
#>
[CmdletBinding()]
param(
    [string]$Target = 'pi@192.168.111.138',
    [string]$IdentityFile = "$env:USERPROFILE\.ssh\138.key",
    [int]$SshPort = 22,
    [string]$Binary,
    [string]$RemoteBase = '/opt/stock_crawler',
    [switch]$Build,
    [string]$ZigPath,
    [switch]$StageOnly,
    [switch]$SkipVerify,
    [int]$BackgroundWaitSeconds = 90
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$RepoRoot = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
$RustTarget = 'armv7-unknown-linux-musleabihf'
$BinaryName = 'stock_crawler_armv7'
# app.json 的 system.grpc_use_port 與 .env 的 MANUAL_BACKFILL_WEB_ADDR。
$GrpcPort = 9001
$WebPort = 9002
# 部署後冒煙測試：金鑰取自 pi 上 stock_crawler 自己的 .env，只打唯讀端點。
# 市場類端點用 DATA_API_KEY；持股類（/api/v1/portfolio/）只接受 DATA_API_PERSONAL_KEY，
# 且 DATA_API_STRICT_SCOPE=true 時必須帶 household_id（未設定個人金鑰時退回 DATA_API_KEY，僅適用相容期）。
$SmokeKeyFile = "$RemoteBase/.env"
$SmokePaths = @(
    '/api/v1/stocks/2330/latest-quote'
    '/api/v1/stocks/screen?min_rs_score=80'
    '/api/v1/portfolio/targets?household_id=1'
    '/api/v1/portfolio/targets/revisions?dimension=stock&household_id=1'
    # 技術頁含區間突破狀態（多讀成交量覆蓋索引）、全市場訊號依來源篩選。
    '/api/v1/stocks/2330/technicals'
    '/api/v1/market/signals?indicator=range_breakout'
)

function Invoke-Checked
{
    param(
        [Parameter(Mandatory = $true)][string]$Command,
        [Parameter(ValueFromRemainingArguments = $true)][string[]]$Arguments
    )

    & $Command @Arguments
    if ($LASTEXITCODE -ne 0)
    {
        throw "指令失敗（exit $LASTEXITCODE）：$Command $( $Arguments -join ' ' )"
    }
}

# 只讀檔頭，不把 29MB 全部載進記憶體。ELF32 的 program header 一定落在前 4KB 內。
function Test-Armv7StaticElf
{
    param([Parameter(Mandatory = $true)][string]$Path)

    $head = New-Object byte[] 4096
    $stream = [IO.File]::OpenRead($Path)
    try
    {
        $read = $stream.Read($head, 0, $head.Length)
    }
    finally
    {
        $stream.Dispose()
    }
    if ($read -lt 64)
    {
        throw "檔案太小，不像是 ELF 執行檔：$Path"
    }

    if ($head[0] -ne 0x7F -or $head[1] -ne 0x45 -or $head[2] -ne 0x4C -or $head[3] -ne 0x46)
    {
        throw "不是 ELF 檔：$Path"
    }
    if ($head[4] -ne 1)
    {
        throw "這是 64-bit ELF（EI_CLASS=$( $head[4] )），Raspberry Pi 3 跑的是 32-bit armv7l。是不是拿到 arm64 那份？"
    }
    if ($head[5] -ne 1)
    {
        throw "不是 little-endian ELF：$Path"
    }

    $machine = [BitConverter]::ToUInt16($head, 0x12)
    if ($machine -ne 0x28)
    {
        throw ("e_machine=0x{0:X} 不是 ARM(0x28)：$Path" -f $machine)
    }

    # ARM 的 e_flags：0x400 = EF_ARM_ABI_FLOAT_HARD。musleabihf 一定有，
    # soft-float 的產物放上去會在啟動時直接掛掉。
    $flags = [BitConverter]::ToUInt32($head, 0x24)
    if (($flags -band 0x400) -eq 0)
    {
        throw ("e_flags=0x{0:X8} 沒有 hard-float 位元，這不是 $RustTarget 的產物" -f $flags)
    }

    # 掃 program header 找 PT_INTERP(3)。有 interpreter 就代表是動態連結
    # （例如 build.sh 的 gnu target），Pi 上不保證有對應的 loader 與 glibc 版本。
    $phoff = [BitConverter]::ToUInt32($head, 0x1C)
    $phentsize = [BitConverter]::ToUInt16($head, 0x2A)
    $phnum = [BitConverter]::ToUInt16($head, 0x2C)
    for ($i = 0; $i -lt $phnum; $i++)
    {
        $offset = $phoff + $i * $phentsize
        if ($offset + 4 -gt $read)
        {
            break
        }
        if ([BitConverter]::ToUInt32($head, $offset) -eq 3)
        {
            throw "這是動態連結的執行檔（含 PT_INTERP），請改用 $RustTarget 的 musl 靜態產物"
        }
    }

    [pscustomobject]@{
        Flags = ('0x{0:X8}' -f $flags)
        SizeMB = [Math]::Round((Get-Item -LiteralPath $Path).Length / 1MB, 1)
    }
}

# ssh/scp 共用的參數：BatchMode 讓沒有金鑰時直接失敗，而不是卡在互動式密碼提示。
$SshArgs = @('-p', "$SshPort", '-o', 'BatchMode=yes')
$ScpArgs = @('-P', "$SshPort", '-o', 'BatchMode=yes')
if (-not [string]::IsNullOrWhiteSpace($IdentityFile))
{
    if (-not (Test-Path -LiteralPath $IdentityFile))
    {
        throw "找不到 SSH 私鑰：$IdentityFile"
    }
    $SshArgs = @('-i', $IdentityFile) + $SshArgs
    $ScpArgs = @('-i', $IdentityFile) + $ScpArgs
}

function Invoke-Remote
{
    param([Parameter(Mandatory = $true)][string]$Script)
    # 工作目錄的本檔在 core.autocrlf=true 的 worktree 會是 CRLF，here-string 會帶著 `r 送到遠端 bash
    # （`do`r` 語法錯誤、pid 檔路徑多一個 CR）；與 stock_go、stock-mcp-go 的部署腳本相同，送出前移除。
    & ssh @SshArgs $Target ($Script -replace "`r", '')
}

# 在 pi 上脫離 SSH 執行指令（目前用於 control.sh update），本機只輪詢結果。
# 2026-11-05 web 部署在本機中斷時，pi 端跟著 SSH 斷線停在「舊版已停、新版未起」（全站 502 約 2 分鐘）；
# 直接 ssh 執行 control.sh update 有同樣的風險（stop 之後、start 之前被中斷）。改由 setsid＋nohup 執行，
# 本機 Ctrl+C、斷線或逾時都不會中斷 pi 端。flock 防止同一單元同時跑兩個 update（回 75）；
# 鎖的 fd 不讓被啟動的服務繼承。執行紀錄放 /dev/shm/stock-deploy-run/<單元>.{log,exit,lock}——
# 不能放部署標記目錄 /dev/shm/stock-deploying：那裡每個檔案都會被主機健康檢查當成部署標記。
function Invoke-RemoteDetached
{
    param(
        [Parameter(Mandatory = $true)][string]$Unit,
        [Parameter(Mandatory = $true)][string]$Directory,
        [Parameter(Mandatory = $true)][string]$Command,
        [int]$TimeoutSeconds = 600
    )
    $run = "/dev/shm/stock-deploy-run/$Unit"
    $launcher = @'
set -eu
run="$1"; dir="$2"; cmd="$3"
mkdir -p "$(dirname "$run")"
rm -f "$run.exit" "$run.log"
setsid nohup bash -c '
  exec 9>"$1.lock"
  if ! flock -n 9; then
    echo "另一個部署正在進行（$1.lock 被鎖住），本次未執行" > "$1.log"
    echo 75 > "$1.exit"
    exit 75
  fi
  cd "$2" && bash -c "$3" > "$1.log" 2>&1 9>&-
  echo $? > "$1.exit"
' _ "$run" "$dir" "$cmd" </dev/null >/dev/null 2>&1 &
echo LAUNCHED
'@
    $b64 = [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes(($launcher -replace "`r", '')))
    $launched = & ssh @SshArgs $Target "echo $b64 | base64 -d | bash -s -- '$run' '$Directory' '$Command'"
    if ($LASTEXITCODE -ne 0 -or (($launched -join "`n") -notmatch 'LAUNCHED'))
    {
        throw "pi 端沒有啟動 $Command：$($launched -join ' ')"
    }

    $finished = $false
    try
    {
        $deadline = (Get-Date).AddSeconds($TimeoutSeconds)
        while ($true)
        {
            Start-Sleep -Seconds 2
            # 連線暫時失敗就下一輪再查；pi 端不受影響。
            $state = & ssh @SshArgs $Target "if [ -s '$run.exit' ]; then echo EXIT `$(cat '$run.exit'); fi"
            if ($LASTEXITCODE -eq 0 -and (($state -join "`n") -match 'EXIT\s+(\d+)'))
            {
                $code = [int]$Matches[1]
                break
            }
            if ((Get-Date) -gt $deadline)
            {
                throw "$Command 等候 $TimeoutSeconds 秒仍未結束；pi 端仍在執行，請查看 ${Target}:$run.log"
            }
        }
        $finished = $true
    }
    finally
    {
        if (-not $finished)
        {
            Write-Host "本機已停止等候，pi 上的 $Command 仍在背景執行，不會停在半途。" -ForegroundColor Yellow
            Write-Host "  查看： ssh $Target 'cat $run.log; cat $run.exit'（exit 0＝成功）" -ForegroundColor Yellow
        }
    }

    $log = & ssh @SshArgs $Target "cat '$run.log' 2>/dev/null"
    $log | ForEach-Object { Write-Host $_ }
    if ($code -eq 75)
    {
        throw "pi 上同一單元的另一個部署正在進行，本次未執行 $Command；完成後再部署"
    }
    return $code
}

# 部署標記：pi 上 stock_crawler 的主機健康檢查讀到最後異動 30 分鐘內的標記時，記憶體與 SD 卡超標只記 info、
# 不發告警（部署本身會讓 swap 用滿、fsync 變慢）。每個單元一個檔案，放在 tmpfs，SD 卡卡住時也寫得進去；
# 寫入失敗不影響部署，只是這次的超標會照常告警。
$DeployMarkerDir = '/dev/shm/stock-deploying'
$DeployUnit = 'stock_crawler'

function Start-DeployMarker
{
    Invoke-Remote "mkdir -p $DeployMarkerDir && printf 'unit=%s\nstarted=%s\n' $DeployUnit `"`$(date -Iseconds)`" > $DeployMarkerDir/$DeployUnit" | Out-Null
}

function Complete-DeployMarker
{
    Invoke-Remote "printf 'finished=%s\n' `"`$(date -Iseconds)`" >> $DeployMarkerDir/$DeployUnit" | Out-Null
}

# --- 0. 建置（-Build）--------------------------------------------------------
if ($Build)
{
    Write-Host "建置 $RustTarget ..." -ForegroundColor Cyan
    if (-not (Get-Command cargo -ErrorAction SilentlyContinue))
    {
        throw '找不到 cargo，請先安裝（完整的工具鏈檢查在 build.ps1）'
    }
    & cargo zigbuild -h *> $null
    if ($LASTEXITCODE -ne 0)
    {
        throw '找不到 cargo-zigbuild，請先執行 build.ps1（會自動安裝）或 cargo install --locked cargo-zigbuild'
    }
    # 找不到 zig、zig 版本不相容、python 查找卡住，都在這裡先擋下，不必等到編譯中途。
    . (Join-Path $PSScriptRoot 'zigbuild-env.ps1')
    Set-ZigBuildEnvironment -ZigPath $ZigPath
    Assert-ZigCc -RustTargets @($RustTarget)

    Push-Location $RepoRoot
    try
    {
        Invoke-Checked cargo zigbuild --target $RustTarget --release
    }
    finally
    {
        Pop-Location
    }

    # 跟 build.ps1 一樣加架構後綴：control.sh 的 move 只認 stock_crawler_armv7 這個名字。
    $built = Join-Path $RepoRoot "target\$RustTarget\release\stock_crawler"
    if (-not (Test-Path -LiteralPath $built))
    {
        throw "建置結束但找不到產物：$built"
    }
    Move-Item -LiteralPath $built -Destination (Join-Path $RepoRoot "target\$RustTarget\release\$BinaryName") -Force
    Write-Host ''
}

# --- 1. 本機預檢 -------------------------------------------------------------
if ([string]::IsNullOrWhiteSpace($Binary))
{
    $candidates = @(
    (Join-Path $RepoRoot "target\$RustTarget\release\$BinaryName"),
    (Join-Path $RepoRoot $BinaryName)
    )
    $Binary = $candidates | Where-Object { Test-Path -LiteralPath $_ } | Select-Object -First 1
    if ([string]::IsNullOrWhiteSpace($Binary))
    {
        throw "找不到 $BinaryName（先跑 build.ps1 / build.bat，或用 -Build）。已找過：`n  $( $candidates -join "`n  " )"
    }
}
if (-not (Test-Path -LiteralPath $Binary))
{
    throw "找不到執行檔：$Binary"
}
# 轉成絕對路徑再往下走。相對路徑對 .NET 的 File API 與 scp 這種原生程式來說，
# 基準是行程啟動時的目錄，不是 PowerShell 的目前位置，兩者不一致會讀到別的檔案。
$Binary = (Resolve-Path -LiteralPath $Binary).ProviderPath

Write-Host '本機預檢...' -ForegroundColor Cyan
$elf = Test-Armv7StaticElf -Path $Binary
$localHash = (Get-FileHash -LiteralPath $Binary -Algorithm SHA256).Hash.ToLower()
Write-Host "  BINARY   $Binary ($( $elf.SizeMB ) MB)"
Write-Host "  TARGET   linux/arm v7 hard-float，靜態連結（e_flags $( $elf.Flags )）"
Write-Host "  SHA256   $localHash"

# --- 2. 遠端預檢 -------------------------------------------------------------
$remoteInfo = Invoke-Remote "uname -m; test -f $RemoteBase/control.sh && echo CONTROL_OK || echo CONTROL_MISSING"
if ($LASTEXITCODE -ne 0)
{
    throw "SSH 連線失敗：$Target"
}
$arch = ($remoteInfo | Select-Object -First 1).Trim()
if ($arch -ne 'armv7l')
{
    throw "遠端架構是 $arch，不是 armv7l"
}
if ($remoteInfo -notcontains 'CONTROL_OK')
{
    throw "遠端找不到 $RemoteBase/control.sh"
}
Write-Host "  REMOTE   $Target ($arch, $RemoteBase)"
Write-Host ''

Start-DeployMarker
try
{
    # --- 3. 上傳 ----------------------------------------------------------------
    # 固定送到 /tmp，不直接覆蓋執行中的檔案，否則會得到 Text file busy(ETXTBSY)。
    Write-Host '上傳執行檔...' -ForegroundColor Cyan
    Invoke-Checked scp @ScpArgs $Binary "${Target}:/tmp/$BinaryName"

    $remoteHash = (Invoke-Remote "sha256sum /tmp/$BinaryName | cut -d' ' -f1" | Select-Object -First 1).Trim()
    if ($remoteHash -ne $localHash)
    {
        throw "上傳後 sha256 不符（遠端 $remoteHash），檔案可能在傳輸中損壞，未執行 update"
    }
    Write-Host "  已上傳並通過 sha256 比對：${Target}:/tmp/$BinaryName"
    Write-Host ''

    if ($StageOnly)
    {
        Write-Host '已上傳但未部署（-StageOnly）。要上線請執行：' -ForegroundColor Yellow
        Write-Host "  ssh $Target `"cd $RemoteBase && ./control.sh update`"" -ForegroundColor Yellow
        return
    }

    # --- 4. 部署 ----------------------------------------------------------------
    # 重啟前先看 healthz 的 active_operations（進行中的排程／回補）：有就等一下讓短工作做完。
    # 逐檔查外站的長迴圈（21:00 股利補抓、06:00 財報）收到關機請求會停在兩檔之間，逾時照常部署。
    Write-Host '檢查進行中的背景工作...' -ForegroundColor Cyan
    $waitRounds = [Math]::Max(1, [int][Math]::Ceiling($BackgroundWaitSeconds / 10))
    $waitScript = @"
for i in `$(seq 1 $waitRounds); do
  n="`$(curl -s -m 5 http://127.0.0.1:$WebPort/api/v1/healthz 2>/dev/null | sed -n 's/.*"active_operations":\([0-9]*\).*/\1/p')"
  if [ -z "`$n" ]; then echo "  healthz 沒有回報 active_operations（舊版或服務未執行），直接部署"; break; fi
  if [ "`$n" = "0" ]; then echo "  沒有進行中的背景工作"; break; fi
  if [ "`$i" = "$waitRounds" ]; then echo "  仍有 `$n 個背景工作，已等 $BackgroundWaitSeconds 秒，照常部署（長迴圈會停在兩檔之間）"; break; fi
  echo "  背景工作 `$n 個進行中，等 10 秒（`$i/$waitRounds）"
  sleep 10
done
"@
    Invoke-Remote $waitScript
    Write-Host 'control.sh update...' -ForegroundColor Cyan
    $updateCode = Invoke-RemoteDetached -Unit $DeployUnit -Directory $RemoteBase -Command './control.sh update'
    if ($updateCode -ne 0)
    {
        throw "control.sh update 失敗（exit $updateCode）"
    }
    Write-Host ''

    if ($SkipVerify)
    {
        Write-Host '已略過驗證（-SkipVerify）。' -ForegroundColor Yellow
        return
    }

    # --- 5. 驗證 ----------------------------------------------------------------
    Write-Host '驗證中（等待服務起來）...' -ForegroundColor Cyan
    Start-Sleep -Seconds 8

    # healthz 重試：Pi 3 上第一個請求特別慢，control.sh start 只保證程序被拉起來。
    $verify = @"
echo "--- proc ---"
# 用 control.sh 寫的 pid file 對照，而不是 pgrep：pgrep -f 會連這段 ssh 指令本身
# 一起匹配到，永遠都「找得到程序」。etimes 是啟動至今的秒數，可看出真的重啟過。
pid="`$(cat "$RemoteBase/bin/stock_crawler.pid" 2>/dev/null)"
ps -p "`${pid:-0}" -o pid=,etimes=,args= 2>/dev/null || echo NONE
echo "--- listen ---"
ss -lntp 2>/dev/null | grep -E ':$GrpcPort|:$WebPort' || echo NONE
echo "--- health ---"
for i in 1 2 3 4 5 6; do
  code="`$(curl -s -m 10 -o /dev/null -w '%{http_code}' http://127.0.0.1:$WebPort/api/v1/healthz 2>/dev/null || echo 000)"
  echo "healthz attempt `$i http=`$code"
  if [ "`$code" = "200" ]; then break; fi
  sleep 10
done
echo "--- smoke ---"
# healthz 不碰資料庫；唯讀打幾個實際查詢的端點，抓出缺表、SQL 錯誤這類只有呼叫才會發現的問題。
# 金鑰取自 stock_crawler 的 .env，只在這台機器上用，不印出；以標準輸入交給 curl，不出現在行程列表。
keyfile="$SmokeKeyFile"
if [ -r "`$keyfile" ]; then
  market_key="`$(grep -E '^DATA_API_KEY=' "`$keyfile" | tail -n 1 | cut -d= -f2- | tr -d '\r"')"
  personal_key="`$(grep -E '^DATA_API_PERSONAL_KEY=' "`$keyfile" | tail -n 1 | cut -d= -f2- | tr -d '\r"')"
  for path in $(($SmokePaths | ForEach-Object { "'$_'" }) -join ' '); do
    key="`$market_key"
    case "`$path" in /api/v1/portfolio/*) [ -n "`$personal_key" ] && key="`$personal_key" ;; esac
    out="`$(printf 'Authorization: Bearer %s\n' "`$key" | curl -s -m 30 -o /dev/null -w '%{http_code} %{time_total}s' -H @- "http://127.0.0.1:$WebPort`$path" 2>/dev/null || echo '000 -')"
    echo "smoke `$out `$path"
  done
else
  echo "smoke skipped（找不到 `$keyfile）"
fi
echo "--- error log ---"
tail -n 5 "$RemoteBase/log/`$(date +%Y-%m-%d)_default_error.log" 2>/dev/null || echo NONE
echo "--- stdout ---"
tail -n 5 "$RemoteBase/bin/nohup.out" 2>/dev/null || echo NONE
"@
    $result = Invoke-Remote $verify
    $result | ForEach-Object { Write-Host "  $_" }

    $text = $result -join "`n"
    $problems = @()
    if ($text -notmatch [regex]::Escape("$RemoteBase/$BinaryName"))
    {
        $problems += '找不到執行中的程序'
    }
    if ($text -notmatch ":$GrpcPort")
    {
        $problems += "gRPC $GrpcPort 沒有監聽"
    }
    if ($text -notmatch ":$WebPort")
    {
        $problems += "Data API $WebPort 沒有監聽"
    }
    if ($text -notmatch 'http=200')
    {
        $problems += '/api/v1/healthz 沒有回 200'
    }
    foreach ($smoke in [regex]::Matches($text, '(?m)^smoke (\d{3}) \S+ (\S+)$'))
    {
        if ($smoke.Groups[1].Value -ne '200')
        {
            $problems += "冒煙測試 $( $smoke.Groups[2].Value ) 回 $( $smoke.Groups[1].Value )"
        }
    }
    if ($text -match '(?m)^smoke skipped')
    {
        Write-Host "  （冒煙測試略過：pi 上沒有 $SmokeKeyFile）" -ForegroundColor Yellow
    }

    Write-Host ''
    if ($problems.Count -gt 0)
    {
        Write-Host '部署完成但驗證有問題：' -ForegroundColor Red
        $problems | ForEach-Object { Write-Host "  - $_" -ForegroundColor Red }
        Write-Host '回滾指令：' -ForegroundColor Yellow
        Write-Host "  ssh $Target `"cd $RemoteBase && ls -t $BinaryName.* | head -1`"" -ForegroundColor Yellow
        Write-Host "  ssh $Target `"cd $RemoteBase && ./control.sh stop && mv <上一行的備份檔> $BinaryName && chmod +x $BinaryName && ./control.sh start`"" -ForegroundColor Yellow
        exit 1
    }

    Write-Host "部署成功：$Target`:$RemoteBase/$BinaryName" -ForegroundColor Green
}
finally
{
    Complete-DeployMarker
}
