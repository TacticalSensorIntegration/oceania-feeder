@echo off
rem Installs the WinUSB driver for RTL-SDR dongles (interface 0) with libwdi's wdi-simple. Needs administrator
rem rights. Run by RtlSdrDriverSetup.exe once the user has pressed Install; not part of the feeder's installer.
rem For each of the two device IDs wdi-simple makes a driver package, self-signs it (its certificate goes into this
rem PC's Root and TrustedPublisher stores; the key is deleted) and installs it.
rem Output goes to driver-install.log beside this script.
rem   DRIVER_DRYRUN=1   write the wdi-simple command lines to the log instead of running them (tests);
rem                     DRIVER_DRYRUN=fail does the same and reports failure
rem Exit code 0 if both device IDs installed, 1 if either failed.
setlocal EnableExtensions EnableDelayedExpansion
cd /d "%~dp0"
set "LOG=%~dp0driver-install.log"
set "FAILED=0"
rem Set out here: a bracket in a name or in %TEMP% would end the block below.
set "DEVNAME=RTL-SDR (Bulk-In, Interface 0)"
set "DEST=%TEMP%\rtlsdr-driver"
>>"%LOG%" echo ==== %DATE% %TIME% driver install
for %%P in (0x2838 0x2832) do (
  >>"%LOG%" echo === WinUSB for VID 0x0bda PID %%P
  set "CMDLINE=wdi-simple.exe --vid 0x0bda --pid %%P --iid 0 --type 0 --name "!DEVNAME!" --dest "!DEST!" --log 0"
  if defined DRIVER_DRYRUN (
    >>"%LOG%" echo dry run: !CMDLINE!
    set "RC=0"
    if /i "%DRIVER_DRYRUN%"=="fail" set "RC=1"
  ) else (
    !CMDLINE! >>"%LOG%" 2>&1
    set "RC=!ERRORLEVEL!"
  )
  >>"%LOG%" echo exit code: !RC!
  if not "!RC!"=="0" set "FAILED=1"
)
exit /b %FAILED%
