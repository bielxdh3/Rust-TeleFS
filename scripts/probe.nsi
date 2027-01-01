; Temporary diagnostic: what do the SHELLEXECUTEINFO string pointers hold in the next System::Call?
Unicode true
OutFile "probe.exe"
RequestExecutionLevel user
SilentInstall silent

Section
  FileOpen $9 "$EXEDIR\probe.txt" w
  System::Call '*(&i60)p .r0'
  System::Call '*$0(i 60, i 0x40, p 0, t "runas", t "$SYSDIR\msiexec.exe", t "/i x.msi /qn /norestart", t "$SYSDIR", i 0, p 0, p 0, p 0, p 0, i 0, p 0, p 0)'
  System::Call '*$0(i, i, p, p .r1, p .r2, p .r3)'
  System::Call '*$1(&t260 .r4)'
  System::Call '*$2(&t260 .r5)'
  System::Call '*$3(&t260 .r6)'
  FileWrite $9 "t in struct: verb=[$4] file=[$5] parameters=[$6]$\r$\n"
  System::Call 'shlwapi::StrDupW(t "runas")p .r1'
  System::Call 'shlwapi::StrDupW(t "$SYSDIR\msiexec.exe")p .r2'
  System::Call 'shlwapi::StrDupW(t "/i x.msi /qn /norestart")p .r3'
  System::Call '*$1(&t260 .r4)'
  System::Call '*$2(&t260 .r5)'
  System::Call '*$3(&t260 .r6)'
  FileWrite $9 "StrDupW:     verb=[$4] file=[$5] parameters=[$6]$\r$\n"
  FileClose $9
SectionEnd
