// Browser-independent Jasmine coverage of series state and mocked navigation.
// Angular DOM/layout tests still use Karma; no Tauri IPC or network is started here.
const fs = require('node:fs');
const ts = require('typescript');
const jasmineCore = require('jasmine-core');
(async () => {
  await import('@angular/compiler');
  require.extensions['.ts'] = (module, filename) => {
    const compiled = ts.transpileModule(fs.readFileSync(filename, 'utf8'), {
      compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS, experimentalDecorators: true },
      fileName: filename,
    });
    module._compile(compiled.outputText, filename);
  };
  const jasmine = jasmineCore.core(jasmineCore);
  const env = jasmine.getEnv();
  Object.assign(globalThis, jasmineCore.interface(jasmine, env));
  env.configure({ random: false });
  let count = 0;
  env.addReporter({
    specDone(result) {
      count++;
      if (result.status === 'failed') {
        console.error(result.fullName);
        for (const failure of result.failedExpectations) console.error(failure.message);
      }
    },
    jasmineDone(result) {
      console.log(`${count} library state specs: ${result.overallStatus}`);
      for (const failure of result.failedExpectations) console.error(failure.message);
      process.exitCode = result.overallStatus === 'passed' ? 0 : 1;
    },
  });
  require('../src/app/category-selection/category-selection.component.spec.ts');
  require('../src/app/home/library-state.spec.ts');
  require('../src/app/home/home.component.spec.ts');
  require('../src/app/series-library/paged-list.spec.ts');
  require('../src/app/series-library/series-library.component.spec.ts');
  await env.execute();
})().catch(error => { console.error(error); process.exitCode = 1; });
