$ErrorActionPreference = 'Stop'
$Log = Join-Path $env:ProgramData 'JC Shell\lan\update-helper.log'
$Pending = Join-Path $env:ProgramData 'JC Shell\lan\update-pending.txt'

function WL($m) {
    $line = "$(Get-Date -Format 'yyyy-MM-dd HH:mm:ss') $m"
    Add-Content -Path $Log -Value $line -Encoding UTF8 -ErrorAction SilentlyContinue
}

WL 'helper start'

if (-not (Test-Path $Pending)) {
    WL 'no pending update'
    exit 0
}

$inst = (Get-Content $Pending -Raw).Trim()
WL "installer=$inst"

if (-not (Test-Path $inst)) {
    WL "installer not found"
    Remove-Item $Pending -Force -ErrorAction SilentlyContinue
    exit 1
}

# 系统服务已在 NSIS PREINSTALL hook 中停止；这里静默安装。
# /S 静默 /UPDATE 更新模式 /R 安装后重启应用
try {
    $p = Start-Process -FilePath $inst -ArgumentList '/S', '/UPDATE', '/R' -Wait -PassThru
    WL "installer exit=$($p.ExitCode)"
} catch {
    WL "installer failed: $_"
}

Remove-Item $Pending -Force -ErrorAction SilentlyContinue
WL 'done'
