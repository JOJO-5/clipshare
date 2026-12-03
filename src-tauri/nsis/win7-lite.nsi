Unicode true
SetCompressor /SOLID lzma
RequestExecutionLevel user
!addplugindir "{{additional_plugins_path}}"
!include MUI2.nsh
!include FileFunc.nsh

!define Product "{{product_name}}"
!define Manufacturer "{{manufacturer}}"
!define Version "{{version}}"
!define Executable "{{main_binary_name}}.exe"
!define InstallKey "Software\${Manufacturer}\${Product}"
!define UninstallKey "Software\Microsoft\Windows\CurrentVersion\Uninstall\${Product}"
!define Runtime "$INSTDIR\webview2-runtime"

Name "${Product} 轻量更新"
OutFile "{{out_file}}"
VIProductVersion "{{version_with_build}}"
VIAddVersionKey "ProductName" "${Product}"
VIAddVersionKey "FileDescription" "${Product} 轻量更新"
VIAddVersionKey "FileVersion" "${Version}"
VIAddVersionKey "ProductVersion" "${Version}"
!if "{{installer_icon}}" != ""
  Icon "{{installer_icon}}"
!endif
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_LANGUAGE "SimpChinese"

Var StagedExe

!macro RequireFile Path
  IfFileExists "${Path}" +2 0
    Goto repair
!macroend

!macro RequireRuntimeFile Path
  ClearErrors
  FileOpen $0 "${Path}" r
  IfErrors repair
  FileSeek $0 0 END $1
  FileClose $0
  IntCmp $1 0 repair repair +1
!macroend

Section
  ; Use the same location registered by the full per-user Win7 installer.
  SetRegView 64
  ReadRegStr $INSTDIR HKCU "${InstallKey}" ""
  StrCmp $INSTDIR "" repair
  !insertmacro RequireFile "$INSTDIR\${Executable}"
  !insertmacro RequireFile "$INSTDIR\uninstall.exe"
  !insertmacro RequireRuntimeFile "${Runtime}\msedgewebview2.exe"
  !insertmacro RequireRuntimeFile "${Runtime}\msedge.dll"
  !insertmacro RequireRuntimeFile "${Runtime}\msedge_elf.dll"
  !insertmacro RequireRuntimeFile "${Runtime}\icudtl.dat"
  !insertmacro RequireRuntimeFile "${Runtime}\resources.pak"
  !insertmacro RequireRuntimeFile "${Runtime}\v8_context_snapshot.bin"
  !insertmacro RequireRuntimeFile "${Runtime}\EBWebView\x64\EmbeddedBrowserWebView.dll"
  ClearErrors
  GetDLLVersion "${Runtime}\msedgewebview2.exe" $0 $1
  IfErrors repair
  ; File version 109.0.1518.78, stored in two DWORDs.
  IntCmp $0 7143424 +1 repair repair
  IntCmp $1 99483726 +1 repair repair

  SetOutPath "$INSTDIR"
  ClearErrors
  GetTempFileName $StagedExe "$INSTDIR"
  IfErrors update_failed
  File "/oname=$StagedExe" "{{main_binary_path}}"
  IfErrors update_failed

try_replace:
  ; A replaceable file does not prove that the old process released its listener.
  StrCpy $2 25
replace_exe:
  nsis_tauri_utils::FindProcessCurrentUser "${Executable}"
  Pop $0
  StrCmp $0 1 0 wait_for_exit
  System::Call 'kernel32::MoveFileExW(w "$StagedExe", w "$INSTDIR\${Executable}", i 9) i.r0'
  StrCmp $0 1 replaced
wait_for_exit:
  Sleep 200
  IntOp $2 $2 - 1
  IntCmp $2 0 busy replace_exe replace_exe

busy:
  MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "请从系统托盘退出当前账号下正在运行的 ClipShare，然后点击重试。" /SD IDCANCEL IDRETRY try_replace
  Goto update_failed

replaced:
  WriteRegStr HKCU "${UninstallKey}" "DisplayVersion" "${Version}"
  Goto finished

repair:
  MessageBox MB_OK|MB_ICONEXCLAMATION "找不到已安装的 ClipShare Win7 或所需的 WebView2 109。请用 Win7 完整安装包安装或修复。" /SD IDOK
  SetErrorLevel 2
  Abort

update_failed:
  StrCmp $StagedExe "" +2
    Delete "$StagedExe"
  SetErrorLevel 1
  Abort "轻量更新未完成，请重试。"

finished:
  SetAutoClose true
SectionEnd

Function .onInstSuccess
  nsis_tauri_utils::FindProcessCurrentUser "${Executable}"
  Pop $0
  StrCmp $0 1 0 done
  ${GetParameters} $0
  ${GetOptions} $0 "/ARGS" $1
  Exec '"$INSTDIR\${Executable}" $1'
done:
FunctionEnd
