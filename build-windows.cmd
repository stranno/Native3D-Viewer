@echo off
setlocal
cd /d "%~dp0"
where cargo >nul 2>nul || (echo Install Rust from https://rustup.rs/ and restart the terminal. & pause & exit /b 1)
where cmake >nul 2>nul || (echo Install CMake and add it to PATH. & pause & exit /b 1)
cargo build --release
if errorlevel 1 (echo Build failed. See the diagnostic above. & pause & exit /b 1)
echo Executable: %CD%\target\release\native3d-viewer.exe
pause
