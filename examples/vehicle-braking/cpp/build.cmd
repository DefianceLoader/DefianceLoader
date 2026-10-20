@echo off
rem Builds defiance_example_vehicle_braking_cpp.dll without CMake, into the folder CMake's Release build uses.
setlocal
set "SOURCE_DIR=%~dp0"
set "OUTPUT_DIR=%SOURCE_DIR%build\Release"
rem An x64 developer prompt already has cl.exe and the Windows SDK. Each step
rem below checks READY rather than jumping past them: cmd can miss goto labels
rem in a file with LF line endings.
set "READY="
if /i "%VSCMD_ARG_TGT_ARCH%"=="x64" where cl >nul 2>nul && set "READY=1"
rem vswhere locates an installed Visual Studio that includes the C++ compiler.
rem Shells started without the usual environment lack %ProgramFiles(x86)%, so
rem look in each Program Files folder, then on PATH.
set "VSWHERE="
if not defined READY for %%D in ("%ProgramFiles(x86)%" "%ProgramFiles%" "%SystemDrive%\Program Files (x86)") do if not defined VSWHERE if exist "%%~D\Microsoft Visual Studio\Installer\vswhere.exe" set "VSWHERE=%%~D\Microsoft Visual Studio\Installer\vswhere.exe"
if not defined READY if not defined VSWHERE for %%I in (vswhere.exe) do set "VSWHERE=%%~$PATH:I"
if not defined READY if not defined VSWHERE (
    echo Visual Studio Build Tools were not found. Install the Desktop development with C++ workload. 1>&2
    exit /b 1
)
set "VS_INSTALL="
if not defined READY for /f "usebackq delims=" %%I in (`"%VSWHERE%" -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath`) do set "VS_INSTALL=%%I"
if not defined READY if not defined VS_INSTALL (
    echo The Visual Studio C++ x64 tools were not found. Install the Desktop development with C++ workload. 1>&2
    exit /b 1
)
rem Load the x64 compiler environment so cl.exe and the Windows SDK are available.
if not defined READY if not exist "%VS_INSTALL%\VC\Auxiliary\Build\vcvars64.bat" (
    echo The Visual Studio x64 build environment is missing. Repair the C++ Build Tools installation. 1>&2
    exit /b 1
)
rem vcvars64.bat runs vswhere itself; put it on PATH for shells that lack it.
if not defined READY for %%P in ("%VSWHERE%") do set "PATH=%PATH%;%%~dpP"
if not defined READY call "%VS_INSTALL%\VC\Auxiliary\Build\vcvars64.bat" >nul
if errorlevel 1 exit /b 1

if not exist "%OUTPUT_DIR%" mkdir "%OUTPUT_DIR%"
if not exist "%OUTPUT_DIR%" exit /b 1

rem A scaffolded plugin has its own include\defiance.hpp; the example reads the SDK's.
cl /nologo /std:c++17 /permissive- /EHsc /W4 /WX /O2 /MT /Z7 /LD ^
    /I "%SOURCE_DIR%..\..\..\crates\api\include" ^
    /Fo"%OUTPUT_DIR%\plugin.obj" "%SOURCE_DIR%src\plugin.cpp" ^
    /link /MACHINE:X64 /INCREMENTAL:NO /DEBUG /OPT:REF /OPT:ICF ^
    /OUT:"%OUTPUT_DIR%\defiance_example_vehicle_braking_cpp.dll" ^
    /IMPLIB:"%OUTPUT_DIR%\defiance_example_vehicle_braking_cpp.lib" ^
    /PDB:"%OUTPUT_DIR%\defiance_example_vehicle_braking_cpp.pdb"
if errorlevel 1 exit /b 1

copy /Y "%SOURCE_DIR%defiance_example_vehicle_braking_cpp.plugin.json" "%OUTPUT_DIR%\defiance_example_vehicle_braking_cpp.plugin.json" >nul
if errorlevel 1 exit /b 1
echo Built "%OUTPUT_DIR%\defiance_example_vehicle_braking_cpp.dll" and its manifest.
exit /b 0
