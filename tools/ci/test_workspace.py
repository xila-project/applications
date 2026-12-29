"""Application package identity, guest feature and publication policy checks."""
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import tomllib
import unittest

from inventory import validate_manifests
from locked_revision import locked_revision

ROOT = Path(__file__).resolve().parents[2]
GUESTS = ('calculator', 'clock', 'weather', 'pixel_painter', 'tile_merge', 'serpent', 'text_editor', 'synth', 'digits', 'story_writer', 'dashboard', 'home_assistant', 'shortcuts', 'hardware_lab')
NATIVE = {'activity': 'xila-activity', 'debug': 'xila-debug-application', 'file_manager': 'xila-file-manager',
          'settings': 'xila-settings', 'terminal': 'xila-terminal', 'package': 'xila-package-application', 'shell/command_line': 'xila-command-line-shell',
          'shell/graphical': 'xila-graphical-shell'}


# The checks that the branch rule "Protect main" requires.
BRANCH_RULE_CHECKS = (
    'Quality / Rust / quality', 'Build / WASI guests', 'Build & Test / Native host', 'Build & Test / WAMR host',
    'Test / ABI (memory_32)', 'Test / ABI (memory_64)', 'Test / Localization (en fr es)',
    'Test / Localization (de pt-BR it)', 'Test / Localization (pl zh-CN)', 'Test / Localization (ja)',
    'Package / all / Build and verify')


def manifest(path):
    return tomllib.loads((ROOT / path).read_text())


class ApplicationPolicy(unittest.TestCase):
    def test_littlefs_configuration_is_owned_by_core(self):
        self.assertFalse((ROOT / 'config/littlefs/little_fs_config.h').exists())
        self.assertNotIn('LITTLEFS_CONFIG', (ROOT / '.cargo/config.toml').read_text())
        binding = manifest('Cargo.toml')['patch']['crates-io']['littlefs2-sys']
        self.assertEqual(binding['git'], 'https://github.com/xila-project/core')
        self.assertEqual(binding.get('branch'), 'main')
        self.assertNotIn('rev', binding)

    def test_wasm_executor_and_guest_api_belong_to_applications(self):
        workspace = manifest('Cargo.toml')['workspace']
        self.assertEqual(workspace['dependencies']['wasm']['path'], 'executables/wasm')
        self.assertIn('executables/wasm', workspace['members'])
        wasm = manifest('executables/wasm/Cargo.toml')
        self.assertEqual(wasm['package']['name'], 'xila-wasm')
        self.assertTrue({'engine_wasmi', 'engine_wamr', 'guest', 'memory_32', 'memory_64'} <= set(wasm['features']))
        self.assertIn('dep:wasmi', wasm['features']['engine_wasmi'])
        self.assertIn('dep:wamr-rust-sdk', wasm['features']['engine_wamr'])
        self.assertNotIn('dep:wasmi', wasm['features']['engine_wamr'])
        self.assertNotIn('dep:wamr-rust-sdk', wasm['features']['engine_wasmi'])

    def test_package_and_binary_names_are_preserved(self):
        for app in GUESTS:
            cargo = manifest(f'executables/{app}/Cargo.toml')
            self.assertEqual(cargo['package']['name'], 'xila-' + app.replace('_', '-'))
            self.assertIn(app, [target['name'] for target in cargo['bin']])
        for path, name in NATIVE.items():
            self.assertEqual(manifest(f'executables/{path}/Cargo.toml')['package']['name'], name)

    def test_wasm_guests_disable_host_defaults(self):
        for app in GUESTS:
            cargo = manifest(f'executables/{app}/Cargo.toml')
            wasm = cargo['target']['cfg(target_arch = "wasm32")']['dependencies']['wasm']
            self.assertFalse(wasm['default-features'])
            self.assertTrue({'graphics', 'memory_32'} <= set(wasm['features']))
            self.assertFalse({'guest', 'control'}.isdisjoint(wasm['features']))
            self.assertTrue({'engine_wasmi', 'engine_wamr'}.isdisjoint(wasm['features']))

    def test_xila_git_sources_track_main_and_platforms_are_dev_only(self):
        # Cargo.lock holds the exact commit; every Xila repository must use the same
        # `branch = "main"` reference so Cargo unifies them in downstream graphs.
        workspace = manifest('Cargo.toml')['workspace']['dependencies']
        manifests = [workspace] + [tomllib.loads(path.read_text()).get('dependencies', {})
                                   for path in (ROOT / 'executables').rglob('Cargo.toml')]
        for dependencies in manifests:
            for key, item in dependencies.items():
                if isinstance(item, dict) and item.get('git', '').startswith('https://github.com/xila-project/'):
                    self.assertEqual(item.get('branch'), 'main', key)
                    self.assertFalse({'rev', 'tag'} & item.keys(), key)
        for repository in ('core', 'package_manager'):
            self.assertRegex(locked_revision(repository), r'^[0-9a-f]{40}$')
        for cargo_path in (ROOT / 'executables').rglob('Cargo.toml'):
            cargo = tomllib.loads(cargo_path.read_text())
            production = [cargo.get('dependencies', {})]
            production.extend(section.get('dependencies', {}) for section in cargo.get('target', {}).values())
            for name in ('testing', 'drivers_native', 'drivers_shared', 'drivers_std'):
                for dependencies in production:
                    self.assertNotIn(name, dependencies, str(cargo_path))

    def test_pr_packaging_never_publishes(self):
        ci = (ROOT / '.github/workflows/ci.yml').read_text()
        self.assertFalse((ROOT / '.github/workflows/release.yml').exists())
        self.assertNotIn('NETBIRD_SETUP_KEY:', ci)
        self.assertNotIn('package-wasm.yml', ci)
        main_push = "github.event_name == 'push' && github.ref == 'refs/heads/main'"
        package_job = ci.split('\n  package:\n', 1)[1].split('\n  release:\n', 1)[0]
        self.assertIn('uses: ./.github/workflows/package-application.yml', package_job)
        self.assertNotIn('runs-on:', package_job)
        self.assertNotIn('secrets: inherit', package_job)
        self.assertIn('${{ ' + main_push + ' &&', package_job)
        keys = re.findall(r"matrix\.app == '([a-z_]+)' && secrets\.(XILA_PACKAGE_SIGNING_SEED_[A-Z_]+_B64)", package_job)
        self.assertCountEqual(keys, [(app, f'XILA_PACKAGE_SIGNING_SEED_{app.upper()}_B64') for app in GUESTS])
        self.assertNotIn('secrets[', package_job)
        # One job for each application on main, one job for all of them elsewhere.
        matrix = re.search(r"fromJSON\(" + re.escape(main_push) + r" &&\s+'(\[[^']*\])' \|\|\s+'\[\"all\"\]'\)", package_job)
        self.assertCountEqual(json.loads(matrix[1]), GUESTS)

        packaging = (ROOT / '.github/workflows/package-application.yml').read_text()
        self.assertIn('SIGN_WITH_SECRET: ${{ ' + main_push + ' }}', packaging)
        self.assertEqual(set(re.findall(r'secrets\.([a-z_]+)', packaging)), {'signing_seed'})
        self.assertNotIn('secrets[', packaging)
        self.assertIn("env.SIGN_WITH_SECRET == 'true' && secrets.signing_seed", packaging)
        self.assertIn('mise run ci:build-package-builder', packaging)
        self.assertIn('mise run ci:package-applications', packaging)
        self.assertNotIn('ci:packages-linker', packaging)
        build_package = (ROOT / 'tools/ci/build_signed_package.sh').read_text()
        self.assertIn('key generate', build_package)
        self.assertIn('check_signing_key.py', build_package)
        keys = json.loads((ROOT / 'packaging/public-keys.json').read_text())
        identifiers = [json.loads((ROOT / f'packaging/{app}.json').read_text())['name'] for app in GUESTS]
        self.assertCountEqual(keys, identifiers)
        configured = [key for key in keys.values() if key is not None]
        self.assertCountEqual(configured, set(configured))
        self.assertIn('run: mise run ci:package-manager-revision', packaging)
        self.assertIn(
            'repository: xila-project/package_manager\n          ref: ${{ steps.package_manager.outputs.revision }}\n',
            packaging)
        self.assertIn('permissions:\n  contents: read', packaging)
        self.assertNotIn('contents: write', packaging)
        loop = (ROOT / 'tools/ci/package_applications.sh').read_text()
        for task in ('ci:stage-package', 'ci:build-signed-package', 'ci:verify-package'):
            self.assertIn(f'mise run {task}', loop)
        # Only the release jobs write, and only on pushes to main.
        release = ci.split('\n  release:\n', 1)[1]
        release_job, release_pr_job = release.split('\n  release-pr:\n', 1)
        for body in (release_job, release_pr_job):
            self.assertIn("if: github.event_name == 'push' && github.ref == 'refs/heads/main'", body)
            self.assertIn('contents: write', body)
        self.assertEqual(ci.count('contents: write'), 2)
        self.assertIn('/dev.xila.$name-$version-wasm32-wasip1.xpk', release_job)
        self.assertNotIn('gh workflow run', release_job)

    def test_branch_rule_checks_match_the_jobs(self):
        ci = (ROOT / '.github/workflows/ci.yml').read_text()
        parts = re.split(r'^  ([a-z-]+):\n', ci.split('\njobs:\n', 1)[1], flags=re.M)
        jobs = dict(zip(parts[1::2], parts[2::2]))
        gated = ['quality', 'guest', 'host', 'wamr', 'abi', 'localization', 'package']
        names = {job: re.search(r'^    name: "(.*)"$', jobs[job], re.M)[1] for job in gated}
        packaging = (ROOT / '.github/workflows/package-application.yml').read_text()
        package = re.search(r'^    name: "(.*)"$', packaging, re.M)[1]
        memories = re.search(r'^        memory: \[(.*)\]$', jobs['abi'], re.M)[1].split(', ')
        locales = re.findall(r'^          - locales: (.*)$', jobs['localization'], re.M)
        # A pull request packages all applications in the `all` job.
        checks = (
            f"{names['quality']} / quality", names['guest'], names['host'], names['wamr'],
            *(names['abi'].replace('${{ matrix.memory }}', memory) for memory in memories),
            *(names['localization'].replace('${{ matrix.locales }}', locale) for locale in locales),
            f"{names['package'].replace('${{ matrix.app }}', 'all')} / {package}")
        self.assertEqual(checks, BRANCH_RULE_CHECKS)
        # A skipped job counts as passed: no condition, and only needs that the rule also requires.
        for job in gated:
            self.assertNotRegex(jobs[job], r'(?m)^    if:', job)
            needs = re.search(r'^    needs: (.*)$', jobs[job], re.M)
            if needs:
                self.assertIn(needs[1], gated, job)
        self.assertNotRegex(packaging, r'(?m)^    if:')
        for text in (ci, packaging):
            self.assertNotIn('continue-on-error', text)
        # The release publishes signed files. It needs each gated job, and its condition keeps `success()`.
        needs = re.search(r'^    needs: \[(.*)\]$', jobs['release'], re.M)[1].split(', ')
        self.assertEqual(needs, gated)
        condition = re.search(r'^    if: (.*)$', jobs['release'], re.M)[1]
        self.assertNotRegex(condition, r'(success|always|failure|cancelled)\s*\(')

    def run_packaging(self, application, signing):
        """Run the packaging loop with a `mise` that fails to sign `clock`."""
        with tempfile.TemporaryDirectory() as directory:
            mock = Path(directory) / 'mise'
            mock.write_text(
                '#!/bin/sh\necho "$2 ${CI_PACKAGE_STAGING##*/} seed=${PACKAGE_SIGNING_KEY:-}"\n'
                'test "$2 ${CI_PACKAGE_STAGING##*/}" != "ci:build-signed-package clock"\n'
            )
            mock.chmod(0o755)
            return subprocess.run(
                ['bash', 'tools/ci/package_applications.sh'], text=True, capture_output=True, cwd=ROOT,
                env=os.environ | {
                    'PATH': f'{directory}:{os.environ["PATH"]}', 'CI_APPLICATION': application,
                    'CI_PACKAGE_STAGING': f'{directory}/source', 'CI_PACKAGE_DIRECTORY': f'{directory}/output',
                    'SIGN_WITH_SECRET': signing, 'PACKAGE_SIGNING_KEY': 'key' if signing == 'true' else '',
                },
            )

    def test_packaging_of_all_applications_continues_after_a_failure(self):
        result = self.run_packaging('all', 'false')
        self.assertEqual(result.returncode, 1)
        for application in (*GUESTS, 'modbus_mqtt', 'sensor_node', 'web_server'):
            self.assertIn(f'ci:stage-package {application} ', result.stdout)
        self.assertNotIn('ci:verify-package clock', result.stdout)
        self.assertIn('::error::packaging failed for: clock\n', result.stdout)

    def test_packaging_gives_the_seed_to_the_signing_task_only(self):
        result = self.run_packaging('weather', 'true')
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn('ci:stage-package weather seed=\n', result.stdout)
        self.assertIn('ci:build-signed-package weather seed=key\n', result.stdout)

    def test_one_seed_does_not_sign_all_applications(self):
        result = self.run_packaging('all', 'true')
        self.assertEqual(result.returncode, 1)
        self.assertNotIn('ci:', result.stdout)

    def test_a_release_attaches_the_presentation_document_and_the_inventory(self):
        with tempfile.TemporaryDirectory() as directory:
            directory = Path(directory)
            # A builder that records its `presentation` arguments and writes the
            # registry entry that the metadata check compares.
            builder = directory / 'xila-package'
            builder.write_text(
                '#!/bin/sh\n'
                'case "$1" in\n'
                'registry) jq "{metadata}" packaging/clock.json > "$6" ;;\n'
                'presentation) echo "$*" ;;\n'
                'esac\n'
            )
            builder.chmod(0o755)
            archive = directory / 'dev.xila.clock-1.0.0-wasm32-wasip1.xpk'
            archive.touch()
            (directory / f'{archive.name}.pub').touch()
            # The digest of the empty module and of the empty archive.
            digest = [{'alg': 'SHA-256', 'content': hashlib.sha256().hexdigest()}]
            (directory / 'clock.wasm').touch()
            name, package, library = 'executables/clock.wasm', 'cargo:xila-clock@1.0.0', 'rust-standard-library'
            (directory / 'clock.cdx.json').write_text(json.dumps({
                'metadata': {'component': {
                    'bom-ref': 'clock', 'name': 'dev.xila.clock', 'version': '1.0.0', 'components': [
                        {'type': 'file', 'bom-ref': f'file:{name}', 'name': name, 'hashes': digest}],
                }},
                'components': [{'bom-ref': package}, {'bom-ref': library}],
                'dependencies': [{'ref': 'clock', 'dependsOn': [package, library]},
                                 {'ref': package, 'dependsOn': []}, {'ref': library, 'dependsOn': []}],
            }))
            commit = '0' * 40
            result = subprocess.run(
                ['bash', 'tools/ci/verify_package.sh'], text=True, capture_output=True, cwd=ROOT,
                env=os.environ | {
                    'CI_PACKAGE_DIRECTORY': str(directory), 'CI_PACKAGE_MANIFEST': 'packaging/clock.json',
                    'CI_WASM_DIRECTORY': str(directory),
                    'XILA_PACKAGE_EXECUTABLE': str(builder), 'GITHUB_REPOSITORY': 'owner/repository',
                    'GITHUB_SHA': commit, 'GITHUB_STEP_SUMMARY': '',
                },
            )
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            inventory = json.loads(archive.with_suffix('.cdx.json').read_text())
        self.assertEqual(inventory['metadata']['component']['hashes'], digest)
        self.assertIn(
            'presentation build packaging/clock.json executables/clock '
            f'https://raw.githubusercontent.com/owner/repository/{commit}/executables/clock/ '
            f'{archive.with_suffix("")}.presentation.json\n', result.stdout)
        release = (ROOT / '.github/workflows/ci.yml').read_text().split('\n  release:\n', 1)[1]
        self.assertIn('gh release upload "$tag" "$archive" "$archive.sha256" "$archive.pub" '
                      '"$presentation" "$inventory"', release)

    def test_shared_quality_keeps_app_specific_checks(self):
        ci = (ROOT / '.github/workflows/ci.yml').read_text()
        tasks = manifest('mise.ci.toml')['tasks']
        self.assertIn('xila-project/workspace/.github/workflows/quality.yml@', ci)
        extra = tasks['ci:quality-extra']['run']
        for check in ('validate_manifests.py', 'unittest discover', 'localization:lint'):
            self.assertIn(check, extra)
        for line in ci.splitlines():
            self.assertNotRegex(line, r'^      - (uses|run|env):')

    def test_japanese_uses_the_same_pinned_core_and_wasi_task_as_other_locales(self):
        ci = (ROOT / '.github/workflows/ci.yml').read_text()
        localization = ci.split('  localization:', 1)[1].split('  package:', 1)[0]
        groups = re.findall(r'^          - locales: (.+)$', localization, re.M)
        self.assertCountEqual([locale for group in groups for locale in group.split()],
                              ['en', 'fr', 'es', 'de', 'pt-BR', 'it', 'pl', 'zh-CN', 'ja'])
        self.assertIn('ja', groups)
        self.assertLess(len(groups), 9)
        self.assertIn('run: mise run ci:localization-group', localization)
        self.assertNotIn('.ci-core-ja', localization)
        self.assertNotIn('.ci-platforms-ja', localization)
        self.assertNotIn('ci:localization-japanese', localization)
        test_step = localization.split('name: "Test | Localization"', 1)[1]
        self.assertNotIn('if: matrix.locale', test_step)
        self.assertNotIn('local_overrides.py', localization)
        self.assertIn('run: mise run ci:core-revision', localization)
        self.assertIn('ref: ${{ steps.core.outputs.revision }}', localization)
        self.assertLess(localization.index('name: "Setup | Resolve locked Core revision"'),
                        localization.index('name: "Setup | Checkout matching Core font tooling"'))
        self.assertIn('XILA_JAPANESE_FONT_PATH:', test_step)
        self.assertIn('run: mise run ci:font-japanese', localization)
        self.assertLess(localization.index('name: "Setup | Rust toolchain and build cache"'),
                        localization.index('name: "Setup | Japanese font"'))
        task = manifest('mise.ci.toml')['tasks']['ci:localization']
        self.assertIn('--locked --target wasm32-wasip1', task['run'])
        self.assertNotIn('--config', task['run'])

    def test_localization_group_checks_remaining_locales_after_failure(self):
        task = manifest('mise.ci.toml')['tasks']['ci:localization-group']
        with tempfile.TemporaryDirectory() as directory:
            mock = Path(directory) / 'mise'
            mock.write_text(
                '#!/bin/sh\nprintf "%s %s %s\\n" "$*" "$EMBEDDED_I18N_LOCALE" "$CARGO_TARGET_DIR"\n'
                'test "$EMBEDDED_I18N_LOCALE" != fr\n'
            )
            mock.chmod(0o755)
            result = subprocess.run(
                ['sh', '-c', task['run']], text=True, capture_output=True,
                env=os.environ | {'PATH': f'{directory}:{os.environ["PATH"]}', 'CI_LOCALES': 'fr it'},
            )
            self.assertEqual(result.returncode, 1)
            self.assertIn('run ci:localization fr target/localization/fr', result.stdout)
            self.assertIn('run ci:localization it target/localization/it', result.stdout)
            self.assertIn('::error::Localization check failed for: fr', result.stdout)
            self.assertNotIn('failed for: fr it', result.stdout)

    def test_localization_group_rejects_an_empty_locale_list(self):
        task = manifest('mise.ci.toml')['tasks']['ci:localization-group']
        result = subprocess.run(
            ['sh', '-c', task['run']], text=True, capture_output=True,
            env=os.environ | {'CI_LOCALES': ' '},
        )
        self.assertEqual(result.returncode, 1)
        self.assertIn('::error::CI_LOCALES names no locale', result.stdout)

    def test_ci_caches_are_separate_and_use_one_wrapper(self):
        ci = (ROOT / '.github/workflows/ci.yml').read_text()
        self.assertIn('mise run ci:packages-host', ci)
        self.assertIn('mise run ci:packages-linker', ci)
        self.assertNotIn('apt-get', ci)
        self.assertIn('v1-apps-host', ci)
        self.assertIn('v1-apps-wasi', ci)
        self.assertIn('v1-apps-localization', ci)
        self.assertIn('cache-mode: objects', ci)
        config = manifest('mise.ci.toml')
        self.assertEqual(config['wrappers']['cargo']['env']['MBX_CARGO_SHIM_MODE'], '1')
        self.assertNotIn('mr-boxington', str(config.get('task_templates', {})))


    def test_host_test_suites_use_pinned_nextest_and_run_doctests(self):
        self.assertRegex(manifest('mise.toml')['vars']['nextest_version'], r'^\d+\.\d+\.\d+$')
        expected = 'cargo-nextest-{{ vars.nextest_version }}'
        for path, name in (('mise.toml', 'test:workspace'), ('mise.ci.toml', 'ci:abi')):
            with self.subTest(task=name):
                task = manifest(path)['tasks'][name]
                self.assertEqual(task['tools']['github:nextest-rs/nextest'], expected)
                self.assertIn('cargo nextest run --locked', task['run'])
                self.assertRegex(task['run'], r'cargo test [^\n]*--doc')
        ci = (ROOT / '.github/workflows/ci.yml').read_text()
        self.assertIn('mise run ci:abi', ci)
        self.assertNotIn('dtolnay/rust-toolchain', ci)

    def test_the_native_programs_are_packaged(self):
        names = [f"xila-{name.replace('_', '-')}" for name in validate_manifests.NATIVE_SERVICES]
        self.assertEqual(manifest('mise.toml')['tasks']['build:native']['run'].split()[2:], names)

    def test_workspace_actions_share_one_pinned_revision(self):
        ci = (ROOT / '.github/workflows/ci.yml').read_text()
        packaging = (ROOT / '.github/workflows/package-application.yml').read_text()
        revisions = set(re.findall(
            r'xila-project/workspace/\.github/(?:actions/setup-rust|workflows/quality\.yml)@([0-9a-f]{40})', ci + packaging))
        self.assertEqual(len(revisions), 1, revisions)


if __name__ == '__main__':
    unittest.main()
