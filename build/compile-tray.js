'use strict';
const { spawnSync } = require('node:child_process');
const path = require('node:path');
const fs = require('node:fs');
const root = path.join(__dirname, '..');
const temp = path.join(root, 'dados', 'build-tmp');
fs.mkdirSync(temp, { recursive: true });
const csc = path.join(process.env.SystemRoot, 'Microsoft.NET', 'Framework64', 'v4.0.30319', 'csc.exe');
const output = path.join(__dirname, 'teledisco-tray.exe');
const result = spawnSync(csc, ['/nologo', '/target:winexe', '/optimize+', '/reference:System.Windows.Forms.dll',
  '/reference:System.Drawing.dll', '/out:' + output, '/win32icon:' + path.join(root, 'assets', 'icon.ico'), path.join(__dirname, 'tray.cs')],
{ stdio: 'inherit', env: { ...process.env, TEMP: temp, TMP: temp }, windowsHide: true });
if (result.error) throw result.error;
process.exitCode = result.status === 0 ? 0 : 1;
