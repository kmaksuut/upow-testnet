; U-PoW 1.0.2 Windows x64 prerequisite check for Microsoft Visual C++ v14 Redistributable.
; - Never downloads loose DLLs from third parties.
; - Verifies Microsoft Authenticode signature before executing the official installer.
; - Never downgrades newer installed versions or removes shared runtimes / user data on uninstall.

!macro NSIS_HOOK_PREINSTALL
  SetRegView 64
  ReadRegDWORD $0 HKLM "SOFTWARE\Microsoft\VisualStudio\14.0\VC\Runtimes\x64" "Installed"
  ReadRegDWORD $1 HKLM "SOFTWARE\Microsoft\VisualStudio\14.0\VC\Runtimes\x64" "Bld"
  ; Installed == 1 and build >= 34209 (VS 2022 17.11+ v14 x64 runtime)
  ${If} $0 == 1
  ${AndIf} $1 >= 34209
    Goto vcredist_done
  ${EndIf}

  MessageBox MB_YESNO|MB_ICONQUESTION \
    "U-PoW Desktop uses the official Microsoft Visual C++ v14 x64 Redistributable for Windows runtime compatibility.$\r$\n$\r$\nDownload and install it now from https://aka.ms/vc14/vc_redist.x64.exe? (Verified Microsoft signature required.)" \
    IDYES vcredist_install IDNO vcredist_skip

  vcredist_install:
    InitPluginsDir
    StrCpy $2 "$PLUGINSDIR\vc_redist.x64.exe"
    ; Download via Windows PowerShell TLS 1.2 and verify Microsoft Authenticode signature before executing.
    nsExec::ExecToStack 'powershell -NoProfile -ExecutionPolicy Bypass -Command "[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12; Invoke-WebRequest -UseBasicParsing -Uri https://aka.ms/vc14/vc_redist.x64.exe -OutFile \"$2\"; $sig = Get-AuthenticodeSignature -LiteralPath \"$2\"; if ($sig.Status -ne \"Valid\" -or $sig.SignerCertificate.Subject -notmatch \"Microsoft\") { Remove-Item -Force \"$2\"; exit 99 }"'
    Pop $3
    Pop $4
    ${If} $3 != 0
      MessageBox MB_OK|MB_ICONEXCLAMATION \
        "Could not download or verify Microsoft Visual C++ Redistributable (offline or blocked).$\r$\n$\r$\nInstall it manually from https://aka.ms/vc14/vc_redist.x64.exe if U-PoW fails to start. Setup will continue."
      Goto vcredist_done
    ${EndIf}
    ExecWait '"$2" /install /passive /norestart' $5
    ${If} $5 == 3010
      SetRebootFlag true
      MessageBox MB_OK|MB_ICONINFORMATION "Microsoft Visual C++ Redistributable installed. A restart may be required after setup finishes."
    ${ElseIf} $5 == 1638
      ; Newer compatible version already installed — leave untouched.
      Goto vcredist_done
    ${ElseIf} $5 != 0
      MessageBox MB_OK|MB_ICONEXCLAMATION "Microsoft Visual C++ Redistributable returned exit code $5. You can repair it later using https://aka.ms/vc14/vc_redist.x64.exe."
    ${EndIf}
    Goto vcredist_done

  vcredist_skip:
    MessageBox MB_OK|MB_ICONINFORMATION "Skipped VC++ Redistributable. The standalone CLI and solo binaries are statically linked, but if any Windows runtime prompt appears install https://aka.ms/vc14/vc_redist.x64.exe."

  vcredist_done:
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  ; Preserve user wallets, keystores, channel state, chain data, and shared VC++ runtimes.
!macroend
