<#
.SYNOPSIS
    cargo zigbuild 的共用前置設定與預檢，由 build.ps1 與 scripts\deploy-armv7.ps1 dot-source。

.DESCRIPTION
    2026-12-07 部署時遇到兩個問題，這裡集中處理：

      1. cargo-zigbuild 找 zig 時會先跑 `python3 -m ziglang version`。Windows 上的 python3 若是
         市集的轉址程式（WindowsApps\python3.exe），在背景執行時會卡住不結束，建置完全不動，
         也不會報錯。本專案不用 pip 版 ziglang，所以未設定 CARGO_ZIGBUILD_PYTHON_PATH 時，
         把它指到一個不存在的路徑，讓 python 查找立即失敗、改用 zig 執行檔。
      2. PATH 上的 zig 若是開發版（當時是 0.18.0-dev），cargo-zigbuild 傳入的 `-mcpu=generic+...`
         會被拒絕（unknown CPU: 'generic'），要等到編譯 C 相依套件時才失敗。
         Assert-ZigCc 先用相同的 -target／-mcpu 跑一次 `zig cc --version`（有時間上限），
         不通就立即停下並說明怎麼修。
         armv7 遇到開發版 zig 時，Assert-ZigCc 會自動改用 `-C target-cpu=cortex-a7` 避開 generic
         （透過 CARGO_TARGET_*_RUSTFLAGS，只影響該 target，不影響 build script）；
         已自行指定 target-cpu 的不覆寫。穩定版 zig 維持原本的 generic。

    所有設定都只改目前 PowerShell 行程的環境變數，不動使用者或系統設定。
#>

# Rust target → cargo-zigbuild 呼叫 zig cc 時帶的 -target 與 -mcpu。
$ZigCcTargets = @{
    'armv7-unknown-linux-musleabihf' = @('arm-linux-musleabihf', 'generic+v7a+vfp3-d32+thumb2-neon')
    'aarch64-unknown-linux-musl'     = @('aarch64-linux-musl', 'generic')
}

# 開發版 zig 不認得 `generic` CPU 時的替代 target-cpu（只有 armv7 有實測過）：
# Rust target → @(rustc 的 -C target-cpu, 預檢用的 zig -mcpu)。
# cortex-a7 是 ARMv7-A + VFPv4 + NEON，正式站的 Raspberry Pi 3B（Cortex-A53）可以執行。
$ZigDevCpuOverrides = @{
    'armv7-unknown-linux-musleabihf' = @('cortex-a7', 'cortex_a7')
}

# 設定 cargo-zigbuild 的環境變數：可指定 zig 執行檔，並跳過 python 查找。
function Set-ZigBuildEnvironment
{
    param([string]$ZigPath)

    if (-not [string]::IsNullOrWhiteSpace($ZigPath))
    {
        if (-not (Test-Path -LiteralPath $ZigPath -PathType Leaf))
        {
            throw "找不到 -ZigPath 指定的 zig：$ZigPath"
        }
        $resolved = (Resolve-Path -LiteralPath $ZigPath).Path
        $env:CARGO_ZIGBUILD_ZIG_PATH = $resolved
        # 一併放到 PATH 最前面，讓 `zig version` 等直接呼叫的指令與實際建置用同一個 zig。
        $env:PATH = "$( Split-Path -Parent $resolved );$env:PATH"
    }

    if ([string]::IsNullOrWhiteSpace($env:CARGO_ZIGBUILD_PYTHON_PATH))
    {
        $env:CARGO_ZIGBUILD_PYTHON_PATH = Join-Path ([IO.Path]::GetTempPath()) 'cargo-zigbuild-skip-python\python.exe'
    }
}

# 讓指定的 Rust target 以 -C target-cpu=<TargetCpu> 建置（只改目前行程的環境變數）。
# 使用者已自行指定 target-cpu 時不覆寫；回傳 $true 代表建置會使用明確的 target-cpu。
function Set-ZigTargetCpu
{
    param(
        [Parameter(Mandatory = $true)][string]$RustTarget,
        [Parameter(Mandatory = $true)][string]$TargetCpu
    )

    $targetVar = 'CARGO_TARGET_' + $RustTarget.ToUpperInvariant().Replace('-', '_') + '_RUSTFLAGS'
    foreach ($name in @('CARGO_ENCODED_RUSTFLAGS', 'RUSTFLAGS', $targetVar))
    {
        $current = [Environment]::GetEnvironmentVariable($name)
        if ($current -match 'target-cpu')
        {
            return $true
        }
    }
    if (-not [string]::IsNullOrWhiteSpace($env:CARGO_ENCODED_RUSTFLAGS))
    {
        return $false
    }

    $flag = "-C target-cpu=$TargetCpu"
    # 只要設了 RUSTFLAGS，cargo 就會忽略 target 專屬的旗標，所以要接在 RUSTFLAGS 後面。
    $name = $( if (-not [string]::IsNullOrWhiteSpace($env:RUSTFLAGS)) { 'RUSTFLAGS' } else { $targetVar } )
    $existing = [Environment]::GetEnvironmentVariable($name)
    [Environment]::SetEnvironmentVariable($name, ("$existing $flag").Trim())
    return $true
}

# 以 cargo-zigbuild 實際使用的參數跑一次 zig cc，確認 zig 可用；失敗或逾時就 throw。
# zig 是開發版而該 target 有替代 CPU 時，會順便設定 -C target-cpu（見 $ZigDevCpuOverrides）。
function Assert-ZigCc
{
    param(
        [Parameter(Mandatory = $true)][string[]]$RustTargets,
        [int]$TimeoutSeconds = 60
    )

    $zig = $env:CARGO_ZIGBUILD_ZIG_PATH
    if ([string]::IsNullOrWhiteSpace($zig))
    {
        $command = Get-Command zig -ErrorAction SilentlyContinue
        if ($null -eq $command)
        {
            throw '找不到 zig：請安裝穩定版 zig 並加入 PATH，或用 -ZigPath 指定 zig.exe'
        }
        $zig = $command.Source
    }
    $version = (& $zig version 2>&1 | Select-Object -First 1)
    Write-Host "  zig $version（$zig）"
    $isDevZig = "$version" -match '-dev'

    $logDir = Join-Path ([IO.Path]::GetTempPath()) 'cargo-zigbuild-preflight'
    New-Item -ItemType Directory -Force -Path $logDir | Out-Null
    $stdout = Join-Path $logDir 'stdout.txt'
    $stderr = Join-Path $logDir 'stderr.txt'

    foreach ($rustTarget in $RustTargets)
    {
        $zigTarget = $ZigCcTargets[$rustTarget]
        if ($null -eq $zigTarget)
        {
            throw "zigbuild-env.ps1 尚未定義 $rustTarget 對應的 zig -target／-mcpu"
        }

        $mcpu = $zigTarget[1]
        $override = $ZigDevCpuOverrides[$rustTarget]
        if ($isDevZig -and $null -ne $override)
        {
            if (Set-ZigTargetCpu -RustTarget $rustTarget -TargetCpu $override[0])
            {
                $mcpu = $override[1]
                Write-Host "  開發版 zig 不認得 generic CPU，$rustTarget 改用 -C target-cpu=$( $override[0] )"
            }
        }

        $arguments = @('zig', 'cc', '--', '-target', $zigTarget[0], "-mcpu=$mcpu", '--version')
        $process = Start-Process -FilePath 'cargo-zigbuild' -ArgumentList $arguments -NoNewWindow -PassThru `
            -RedirectStandardOutput $stdout -RedirectStandardError $stderr
        # Windows PowerShell 5.1 要先取過 Handle，結束後 ExitCode 才不會是 $null。
        $null = $process.Handle
        if (-not $process.WaitForExit($TimeoutSeconds * 1000))
        {
            & taskkill /T /F /PID $process.Id *> $null
            throw ("zig cc 預檢 $TimeoutSeconds 秒未結束（$rustTarget），已中止。" +
                    '常見原因是 python3 為 Windows 市集轉址程式；請確認 CARGO_ZIGBUILD_PYTHON_PATH 沒有指向它。')
        }
        if ($process.ExitCode -ne 0)
        {
            # zig 失敗時會先列出整份 CPU 清單，只留 error 行；沒有 error 行才取最後兩行非空白輸出。
            $lines = @(Get-Content -LiteralPath $stdout, $stderr -ErrorAction SilentlyContinue | Where-Object { $_.Trim() })
            $errorLines = @($lines | Where-Object { $_ -match 'error' })
            $detail = $( if ($errorLines.Count -gt 0) { $errorLines } else { $lines | Select-Object -Last 2 } ) -join "`n  "
            throw ("zig cc 預檢失敗（$rustTarget，zig $version）：`n  $detail`n" +
                    "若是 unknown CPU: 'generic'，代表這版 zig（多半是開發版）與 cargo-zigbuild 不相容，" +
                    '請用 -ZigPath 指定穩定版 zig.exe，或把 PATH 上的 zig 換成穩定版。')
        }
        Write-Host "  zig cc 預檢通過：$rustTarget"
    }
}
