// Usage: node validate-schema.mjs MANIFEST_DIR
// Validates the version, installer and defaultLocale manifests in MANIFEST_DIR
// against the published JSON schemas (the manifests name their schema version).
// Needs the npm packages ajv and js-yaml; see scripts/winget/README.md.
import { readFileSync, readdirSync } from 'node:fs';
import { join } from 'node:path';
import { createRequire } from 'node:module';
const require = createRequire(process.cwd() + '/');
const Ajv = require('ajv');
const yaml = require('js-yaml');

const dir = process.argv[2];
let failed = false;
for (const file of readdirSync(dir).filter((f) => f.endsWith('.yaml'))) {
  const doc = yaml.load(readFileSync(join(dir, file), 'utf8'), { schema: yaml.JSON_SCHEMA });
  const kind = { version: 'version', installer: 'installer', defaultLocale: 'defaultLocale' }[doc.ManifestType];
  if (!kind) throw new Error(`${file}: unexpected ManifestType ${doc.ManifestType}`);
  const url = `https://aka.ms/winget-manifest.${kind}.${doc.ManifestVersion}.schema.json`;
  const schema = await (await fetch(url)).json();
  const ajv = new Ajv({ allErrors: true, strict: false, validateFormats: false });
  const validate = ajv.compile(schema);
  if (validate(doc)) {
    console.log(`ok   ${file}`);
  } else {
    failed = true;
    console.log(`FAIL ${file}`);
    for (const e of validate.errors) console.log(`  ${e.instancePath} ${e.message}`);
  }
}
process.exit(failed ? 1 : 0);
