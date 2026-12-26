@echo off
rem Momo starts in the new worktree even when it found this hook in the main checkout.
if not "%MOMO_HOOK%"=="setup" (
  cd /d "%~dp0.." || exit /b 1
)
bun scripts/worktree-install.ts || exit /b 1
git config core.hooksPath .githooks
