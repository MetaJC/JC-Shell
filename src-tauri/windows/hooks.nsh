; =====================================================================
; JC Shell - NSIS installer hooks
;
; Purpose: keep the 0.2.1+ installer compatible with OLD clients (< 0.2.1)
; whose self-built updater simply runs the downloaded installer
; (interactive, no /S) and then calls app.exit(0).
;
; Those old processes may not actually terminate (system tray + the
; single-instance plugin keep them alive), which leaves the app exe file-
; locked and makes the installer's built-in "app is running" check fail.
;
; This hook runs right BEFORE the template's CheckIfAppIsRunning and
; force-closes any running instance so the installation can proceed.
;
; Note: for 0.2.1+ clients this is a no-op, because the update helper has
; already closed the app before launching the installer with /S /UPDATE /R.
; =====================================================================

; 服务与用户会话通知器共用同一个 EXE；只停服务只会留下 notifier 文件锁。
; 安装和卸载共用同一套清理流程：禁止服务自动恢复，删除服务后反复结束进程，
; 必须确认进程消失且 EXE 已删除，否则中止安装/卸载，避免出现“卸载成功但仍运行”。
!macro StopJCShellLanServiceImpl FUNCTION SUFFIX
Function ${FUNCTION}
  DetailPrint "Stopping JC Shell file receiver service..."
  nsExec::Exec 'sc.exe query JCShellFileReceiver'
  Pop $R0
  StrCmp $R0 0 jc${SUFFIX}_service_found
  StrCmp $R0 1060 jc${SUFFIX}_service_missing
  ; 5 = 拒绝访问：说明已装的是 perMachine 系统版服务，而当前安装程序没有管理员权限。
  ; 这种情况下后面的 sc stop/delete、taskkill 全部会失败，直接给出准确提示，不要空转重试。
  StrCmp $R0 5 jc${SUFFIX}_access_denied
  DetailPrint "Warning: failed to query JCShellFileReceiver (exit $R0)."
  Goto jc${SUFFIX}_service_missing

jc${SUFFIX}_service_found:
  ; 先清除失败恢复动作并禁用启动，避免 taskkill 服务进程后被 SCM 重新拉起。
  ; 空字符串必须保留引号；actions= 本身会被 sc.exe 判为无效参数。
  nsExec::ExecToLog 'sc.exe failure JCShellFileReceiver reset= 86400 actions= $\"$\"'
  Pop $R0
  StrCmp $R0 0 jc${SUFFIX}_recovery_disabled
  DetailPrint "Warning: failed to clear JCShellFileReceiver recovery actions (exit $R0)."

jc${SUFFIX}_recovery_disabled:
  nsExec::ExecToLog 'sc.exe config JCShellFileReceiver start= disabled'
  Pop $R0
  StrCmp $R0 0 jc${SUFFIX}_startup_disabled
  DetailPrint "Warning: failed to disable JCShellFileReceiver startup (exit $R0)."

jc${SUFFIX}_startup_disabled:
  nsExec::ExecToLog 'sc.exe stop JCShellFileReceiver'
  Pop $R0
  StrCmp $R0 0 jc${SUFFIX}_service_stopped
  StrCmp $R0 1062 jc${SUFFIX}_service_stopped
  DetailPrint "Warning: failed to stop JCShellFileReceiver (exit $R0)."

jc${SUFFIX}_service_stopped:
  Sleep 1200
  ; 先删除服务注册再结束进程，确保即使停止请求超时也不会自动重启。
  nsExec::ExecToLog 'sc.exe delete JCShellFileReceiver'
  Pop $R0
  StrCmp $R0 0 jc${SUFFIX}_service_deleted
  StrCmp $R0 1060 jc${SUFFIX}_service_deleted
  StrCmp $R0 1072 jc${SUFFIX}_service_deleted
  DetailPrint "Warning: failed to delete JCShellFileReceiver (exit $R0)."

jc${SUFFIX}_service_deleted:
jc${SUFFIX}_service_missing:
  ; taskkill 的退出码不能单独证明进程消失；独立枚举两个会话中的同名进程。
  StrCpy $R1 0
jc${SUFFIX}_kill_loop:
  nsExec::Exec 'taskkill /F /T /IM jc-lan-service.exe'
  Pop $R3
  nsExec::Exec 'powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -Command "if (@(Get-Process -Name jc-lan-service -ErrorAction SilentlyContinue).Count -eq 0) { exit 0 }; exit 1"'
  Pop $R0
  StrCmp $R0 0 jc${SUFFIX}_process_done
  IntOp $R1 $R1 + 1
  StrCmp $R1 20 jc${SUFFIX}_process_failed
  Sleep 500
  Goto jc${SUFFIX}_kill_loop

jc${SUFFIX}_process_failed:
  DetailPrint "ERROR: jc-lan-service.exe is still running (taskkill exit $R3, process check exit $R0)."
  MessageBox MB_OK|MB_ICONSTOP "无法停止 JC Shell 文件接收进程，安装/卸载已中止。$\r$\n$\r$\n请确认安装程序已获得管理员权限（右键「以管理员身份运行」），并在任务管理器中结束 jc-lan-service.exe 后重试。"
  SetErrorLevel 1
  Abort

jc${SUFFIX}_process_done:
  ; sc delete 可能返回“已标记删除”，等待 SCM 释放注册句柄并再次验证。
  StrCpy $R2 0
jc${SUFFIX}_service_verify_loop:
  IntOp $R2 $R2 + 1
  nsExec::Exec 'sc.exe delete JCShellFileReceiver'
  Pop $R0
  Sleep 500
  nsExec::Exec 'sc.exe query JCShellFileReceiver'
  Pop $R0
  StrCmp $R0 1060 jc${SUFFIX}_service_verified
  StrCmp $R0 0 jc${SUFFIX}_service_still_present
  DetailPrint "Warning: failed to verify JCShellFileReceiver deletion (exit $R0)."
  Goto jc${SUFFIX}_service_still_present

jc${SUFFIX}_service_still_present:
  StrCmp $R2 10 jc${SUFFIX}_service_verify_failed
  Goto jc${SUFFIX}_service_verify_loop

jc${SUFFIX}_service_verify_failed:
  DetailPrint "ERROR: JCShellFileReceiver is still registered after process cleanup."
  MessageBox MB_OK|MB_ICONSTOP "JC Shell 文件接收服务未能彻底移除，安装/卸载已中止。$\r$\n$\r$\n请关闭“服务”管理窗口后重试；服务删除可能因打开的注册句柄而延迟完成。"
  SetErrorLevel 1
  Abort

jc${SUFFIX}_service_verified:
  ; 在安装器继续复制/删除文件前直接验证目标 EXE 已可删除，避免静默留下文件锁。
  ClearErrors
  Delete "$INSTDIR\binaries\jc-lan-service.exe"
  IfErrors jc${SUFFIX}_file_delete_failed
  Goto jc${SUFFIX}_done

jc${SUFFIX}_file_delete_failed:
  DetailPrint "ERROR: failed to delete $INSTDIR\binaries\jc-lan-service.exe."
  MessageBox MB_OK|MB_ICONSTOP "无法删除 JC Shell 文件接收程序，安装/卸载已中止。$\r$\n$\r$\n请确认没有其他程序占用该文件后重试。"
  SetErrorLevel 1
  Abort

jc${SUFFIX}_access_denied:
  DetailPrint "ERROR: access denied on JCShellFileReceiver. Administrator rights required."
  MessageBox MB_OK|MB_ICONSTOP "需要管理员权限才能安装/卸载 JC Shell。$\r$\n$\r$\n系统里已存在「JC Shell 文件接收服务」（以 SYSTEM 身份运行），当前安装程序没有管理员权限，无法停止它。$\r$\n$\r$\n请对安装包右键选择「以管理员身份运行」后重试。"
  SetErrorLevel 1
  Abort

jc${SUFFIX}_done:
FunctionEnd
!macroend

!insertmacro StopJCShellLanServiceImpl StopJCShellLanService install
!insertmacro StopJCShellLanServiceImpl un.StopJCShellLanService uninstall

!macro NSIS_HOOK_PREINSTALL
  DetailPrint "Closing running ${PRODUCTNAME} (update compatibility)..."
  nsExec::Exec 'taskkill /F /IM ${MAINBINARYNAME}.exe'
  Pop $R0
  StrCmp $R0 0 jc_main_process_killed
  StrCmp $R0 128 jc_main_process_done
  DetailPrint "Warning: failed to stop ${MAINBINARYNAME}.exe (exit $R0)."
  Goto jc_main_process_done

jc_main_process_killed:
  Sleep 500

jc_main_process_done:
  Call StopJCShellLanService
!macroend

; =====================================================================
; 资源管理器「文件右键 → 免流发送到手机」集成
; 注册到 HKCU\Software\Classes\*\shell（所有文件类型），图标用安装目录内
; 随包分发的 icon.ico，命令把完整路径作为 --send-to-phone 参数交给主程序。
; 仅当前用户生效，不需要管理员权限；卸载时由 POSTUNINSTALL 清理。
; =====================================================================
!macro NSIS_HOOK_POSTINSTALL
  ; 通知点击依赖自定义协议；安装时即注册，避免用户从未启动主程序时无法唤起。
  WriteRegStr HKCU "Software\Classes\jc-shell" "" "URL:JC Shell Protocol"
  WriteRegStr HKCU "Software\Classes\jc-shell" "URL Protocol" ""
  WriteRegStr HKCU "Software\Classes\jc-shell\DefaultIcon" "" "$INSTDIR\${MAINBINARYNAME}.exe,0"
  WriteRegStr HKCU "Software\Classes\jc-shell\shell\open\command" "" '"$INSTDIR\${MAINBINARYNAME}.exe" "%1"'

  WriteRegStr HKCU "Software\Classes\*\shell\JCShellSendToPhone" "" "发送到手机（免流量）"
  ; 直接用主程序内嵌的 JC Shell 图标，避免依赖资源文件在 $INSTDIR 的具体落点
  WriteRegStr HKCU "Software\Classes\*\shell\JCShellSendToPhone" "Icon" "$INSTDIR\${MAINBINARYNAME}.exe,0"
  WriteRegStr HKCU "Software\Classes\*\shell\JCShellSendToPhone\command" "" '"$INSTDIR\${MAINBINARYNAME}.exe" --send-to-phone "%1"'

  ; ===== V2：删除旧版 HKCU 启动项（迁移到系统服务，避免双重常驻） =====
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "JC Shell 文件互传服务"

  ; ===== V2：授予共享数据目录写权限 =====
  ; SYSTEM 服务与当前用户都要能读写 C:\ProgramData\JC Shell\lan\lan.db
  CreateDirectory "$COMMONPROGRAMDATA\JC Shell\lan"
  nsExec::ExecToLog 'icacls "$COMMONPROGRAMDATA\JC Shell\lan" /grant *S-1-5-32-545:(OI)(CI)F /T /Q'
  Pop $R0
  nsExec::ExecToLog 'icacls "$COMMONPROGRAMDATA\JC Shell\lan" /grant *S-1-5-18:(OI)(CI)F /T /Q'
  Pop $R0

  ; ===== V2：注册「文件接收服务」（仅 perMachine 系统版；currentUser 无管理员装不了服务） =====
  !if "${INSTALLMODE}" == "perMachine"
    ; 以 SYSTEM 运行于 Session 0，未登录 Windows 也能接收文件。
    ; 由服务程序自身注册，windows-service 会正确给带空格的 ImagePath 加引号；
    ; 之前直接用 sc create 生成的路径未加引号，服务启动会报“系统找不到指定的文件”。
    DetailPrint "Installing JC Shell file receiver service..."
    nsExec::ExecToLog '"$INSTDIR\binaries\jc-lan-service.exe" --install'
    Pop $R0
    StrCmp $R0 0 jc_service_installed
    DetailPrint "Warning: failed to install JCShellFileReceiver (exit $R0)."

jc_service_installed:
    nsExec::ExecToLog 'sc description JCShellFileReceiver "JC Shell 文件接收服务。用于在您未打开 JC Shell 时，接收同一网络内其他设备发送的文件和消息，并弹出提醒。请勿停止此服务，否则将无法接收文件。"'
    Pop $R0
    StrCmp $R0 0 jc_service_described
    DetailPrint "Warning: failed to set JCShellFileReceiver description (exit $R0)."

jc_service_described:
    nsExec::ExecToLog 'sc failure JCShellFileReceiver reset= 86400 actions= restart/60000/restart/60000/restart/60000'
    Pop $R0
    StrCmp $R0 0 jc_service_failure_configured
    DetailPrint "Warning: failed to set JCShellFileReceiver recovery actions (exit $R0)."

jc_service_failure_configured:
    nsExec::ExecToLog 'sc start JCShellFileReceiver'
    Pop $R0
    StrCmp $R0 0 jc_service_started
    StrCmp $R0 1056 jc_service_started
    DetailPrint "Warning: failed to start JCShellFileReceiver (exit $R0)."

jc_service_started:
  !else
    ; currentUser 版：退回登录自启后台进程（无服务，不弹 UAC）
    WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "JC Shell 文件互传服务" '"$INSTDIR\${MAINBINARYNAME}.exe" --lan-host'
  !endif

  ; ===== V2：用户会话通知器（登录自启，负责弹 toast；服务在 Session 0 弹不了） =====
  ; 值名明确标注用途，避免用户误以为是多余自启而禁用（服务被禁用才真正影响接收）。
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "JC Shell 文件接收提醒" '"$INSTDIR\binaries\jc-lan-service.exe" --notifier'
  ; 安装后立即拉起一次：Run 项要等下次登录才生效，否则装完当场收不到 toast。
  ClearErrors
  Exec '"$INSTDIR\binaries\jc-lan-service.exe" --notifier'
  IfErrors jc_notifier_failed jc_notifier_started

jc_notifier_failed:
  DetailPrint "Warning: failed to start the JC Shell notification helper."

jc_notifier_started:

  !if "${INSTALLMODE}" == "perMachine"
    ; ===== V2：高权限更新助手（SYSTEM 计划任务，保证后续静默更新无 UAC） =====
    ; update-helper.ps1 由 tauri.conf.system.json 的 resources 随包分发到 $INSTDIR\windows\。
    nsExec::ExecToLog 'schtasks /Create /TN "JC Shell Update Helper" /TR "powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File \"$INSTDIR\windows\update-helper.ps1\"" /SC ONCE /ST 00:00 /RU SYSTEM /RL HIGHEST /F'
    Pop $R0
  !endif
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  ; POSTUNINSTALL 在文件删除之后才运行，必须在 PREUNINSTALL 先释放 EXE 文件锁。
  Call un.StopJCShellLanService
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  DeleteRegKey HKCU "Software\Classes\jc-shell"
  DeleteRegKey HKCU "Software\Classes\*\shell\JCShellSendToPhone"
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "JC Shell 文件互传服务"
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "JC Shell 文件接收提醒"
  nsExec::ExecToLog 'schtasks /Delete /TN "JC Shell Update Helper" /F'
  Pop $R0
  ; 注意：共享数据 $COMMONPROGRAMDATA\JC Shell\lan 故意不删，保留已接收文件。
  ; 「登录失效不再提示」标记存在数据目录而非安装目录，卸载时单独清除，
  ; 保证重新安装后恢复提示（见 login_expired_suppressed.txt）
  Delete "$APPDATA\JC Shell\suppress_login_expired.txt"
!macroend
