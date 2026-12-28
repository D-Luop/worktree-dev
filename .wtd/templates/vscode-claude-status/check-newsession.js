// New Session paste parsing and slug proposals. Run by build-vsix.py.
const assert = require('assert');
const ns = require('./newsession.js');

assert.deepStrictEqual(ns.parseTicket('https://github.com/cli/cli/issues/10000'), { repo: 'cli/cli', number: 10000, kind: 'issue', url: 'https://github.com/cli/cli/issues/10000' });
assert.deepStrictEqual(ns.parseTicket(' github.com/o/r.js/pull/7/files#diff-1 '), { repo: 'o/r.js', number: 7, kind: 'pr', url: 'https://github.com/o/r.js/pull/7' });
assert.strictEqual(ns.parseTicket('o/r#3').url, 'https://github.com/o/r/issues/3');
assert.strictEqual(ns.parseTicket('https://github.com/o/r'), null);
assert.strictEqual(ns.parseTicket('#3'), null);
assert.strictEqual(ns.parseTicket('worktree'), null);

assert.deepStrictEqual(ns.parseRepoSource('https://github.com/o/Repo.git'), { url: 'https://github.com/o/Repo.git', name: 'Repo', github: 'o/Repo' });
assert.deepStrictEqual(ns.parseRepoSource('github.com/o/r/tree/main'), { url: 'https://github.com/o/r.git', name: 'r', github: 'o/r' });
assert.strictEqual(ns.parseRepoSource('git@github.com:o/r.git').github, 'o/r');
assert.strictEqual(ns.parseRepoSource('o/r').url, 'https://github.com/o/r.git');
assert.deepStrictEqual(ns.parseRepoSource('git@gitlab.com:g/sub/proj.git'), { url: 'git@gitlab.com:g/sub/proj.git', name: 'proj' });
assert.deepStrictEqual(ns.parseRepoSource('https://gitlab.com/g/proj/'), { url: 'https://gitlab.com/g/proj/', name: 'proj' });
assert.strictEqual(ns.parseRepoSource('just words'), null);
assert.strictEqual(ns.parseRepoSource(''), null);

const repos = [
  { slug: 'a', url: 'https://github.com/Acme/API', github_detected: 'Acme/API', github: null },
  { slug: 'b', url: '(local)', github_detected: null, github: { repo: 'acme/web' } },
  { slug: 'c', url: 'git@github.com:acme/cli.git', github_detected: null, github: null },
];
assert.strictEqual(ns.repoFor(repos, 'acme/api').slug, 'a');
assert.strictEqual(ns.repoFor(repos, 'acme/web').slug, 'b');
assert.strictEqual(ns.repoFor(repos, 'acme/cli').slug, 'c');
assert.strictEqual(ns.repoFor(repos, 'acme/none'), null);

assert.strictEqual(ns.proposeSlug('CLI', []), 'cli');
assert.strictEqual(ns.proposeSlug('cli', ['cli', 'cli-2']), 'cli-3');
assert.strictEqual(ns.proposeSlug('plan', []), 'plan-2');
assert.strictEqual(ns.proposeSlug('r.js', []), 'r-js');
assert.strictEqual(ns.validSlug('ok_1', []), null);
assert.ok(ns.validSlug('a b', []));
assert.ok(ns.validSlug('x', ['x']));
console.log('newsession checks ok');
