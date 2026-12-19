// Installs the packaged extension ($FLOWY_VSIX) into a fresh VS Code and runs suite.js in it.
// Run by in-container.sh; see run-in-vm.sh.
const cp = require('child_process');
const fs = require('fs');
const path = require('path');
const {
  downloadAndUnzipVSCode,
  resolveCliArgsFromVSCodeExecutablePath,
  runTests,
} = require('@vscode/test-electron');

async function main() {
  const work = process.env.WORK;
  const extensionsDir = path.join(work, 'extensions');
  const userDataDir = path.join(work, 'user-data');
  fs.rmSync(extensionsDir, { recursive: true, force: true });
  fs.rmSync(userDataDir, { recursive: true, force: true });

  const exe = await downloadAndUnzipVSCode({ version: 'stable', cachePath: path.join(work, 'vscode') });
  const [cli] = resolveCliArgsFromVSCodeExecutablePath(exe);
  const dirs = ['--no-sandbox', '--extensions-dir', extensionsDir, '--user-data-dir', userDataDir];
  cp.execFileSync(cli, [...dirs, '--install-extension', process.env.FLOWY_VSIX], { stdio: 'inherit' });

  await runTests({
    vscodeExecutablePath: exe,
    extensionDevelopmentPath: __dirname,
    extensionTestsPath: path.join(__dirname, 'suite.js'),
    launchArgs: [...dirs, '--disable-gpu', '--disable-workspace-trust', '--skip-welcome', '--skip-release-notes'],
    extensionTestsEnv: { FLOWY_REPO: process.env.FLOWY_REPO, FLOWY_OUT: process.env.FLOWY_OUT },
  });
}

main().catch((e) => {
  console.error(e);
  process.exit(1);
});
