// Valida archivos .glb con gltf-validator de Khronos.
// Uso: node validar.mjs <carpeta de los motores> <archivo.glb>...
// Escribe en stdout un JSON: [{file, errors, warnings, infos, messages}]
// con los mensajes de error y aviso (código, puntero y texto).
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { basename, join } from "node:path";

const [dir, ...files] = process.argv.slice(2);
const validator = createRequire(join(dir, "package.json"))("gltf-validator");

const out = [];
for (const file of files) {
    const report = await validator.validateBytes(new Uint8Array(readFileSync(file)), {
        uri: basename(file),
        maxIssues: 100,
    });
    const issues = report.issues;
    out.push({
        file,
        errors: issues.numErrors,
        warnings: issues.numWarnings,
        infos: issues.numInfos,
        messages: issues.messages
            .filter((m) => m.severity <= 1)
            .map((m) => ({ code: m.code, severity: m.severity, pointer: m.pointer ?? "", message: m.message })),
    });
}
process.stdout.write(JSON.stringify(out));
