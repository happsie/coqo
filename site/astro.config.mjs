// @ts-check
import { defineConfig } from 'astro/config';
import starlight from '@astrojs/starlight';
import starlightLinksValidator from 'starlight-links-validator';

const page = (slug, label) => ({ slug, label });

export default defineConfig({
  site: 'https://happsie.github.io',
  base: '/coqo',
  integrations: [
    starlight({
      title: 'Coqo',
      description: 'Documentation for Coqo, an agent-first desktop editor.',
      logo: {
        light: './src/assets/coqo-logo-light.svg',
        dark: './src/assets/coqo-logo-dark.svg',
        alt: 'Coqo',
        replacesTitle: true,
      },
      favicon: '/favicon.svg',
      social: [{ icon: 'github', label: 'GitHub', href: 'https://github.com/happsie/coqo' }],
      editLink: { baseUrl: 'https://github.com/happsie/coqo/edit/main/site/' },
      plugins: [starlightLinksValidator()],
      sidebar: [
        {
          label: 'Start',
          items: [
            page('start/getting-started', 'Getting started'),
            page('start/install', 'Install'),
            page('start/update-and-uninstall', 'Update and uninstall'),
          ],
        },
        {
          label: 'Workbench',
          collapsed: true,
          items: [
            page('workbench/overview', 'Overview'),
            page('workbench/files-and-editor', 'Files and editor'),
            page('workbench/find', 'Find'),
            page('workbench/terminal', 'Terminal'),
            page('workbench/git', 'Git'),
            page('workbench/worktrees', 'Worktrees'),
            page('workbench/run', 'Run'),
            page('workbench/themes', 'Themes'),
            page('workbench/settings', 'Settings'),
            page('workbench/shortcuts', 'Shortcuts'),
          ],
        },
        {
          label: 'Agents',
          collapsed: true,
          items: [
            page('agents/claude-and-codex', 'Claude and Codex'),
            page('agents/other-agents', 'Other ACP agents'),
            page('agents/chat', 'Chat'),
            page('agents/sessions-and-alerts', 'Sessions and alerts'),
            page('agents/home', 'Home'),
            page('agents/bolt', 'Bolt'),
          ],
        },
        {
          label: 'Understand and review',
          collapsed: true,
          items: [
            page('understand/questions', 'Questions'),
            page('understand/walkthrough', 'Walkthrough'),
            page('understand/skeleton', 'Skeleton'),
            page('understand/drift', 'Drift'),
            page('understand/diff-review', 'Diff review'),
            page('understand/code-graph', 'Code graph'),
            page('understand/pull-requests', 'Pull requests'),
          ],
        },
        {
          label: 'Languages',
          collapsed: true,
          items: [
            page('languages/overview', 'Overview'),
            page('languages/supported', 'Supported'),
            page('languages/troubleshooting', 'Troubleshooting'),
          ],
        },
        {
          label: 'Mods',
          collapsed: true,
          items: [
            page('mods/overview', 'Overview'),
            page('mods/install-and-permissions', 'Install and permissions'),
            page('mods/write-a-mod', 'Write a mod'),
          ],
        },
        {
          label: 'Reference',
          collapsed: true,
          items: [
            page('reference/glossary', 'Glossary'),
            page('reference/agent-tools', 'Agent tools'),
            page('reference/privacy-and-security', 'Privacy and security'),
            page('reference/troubleshooting', 'Troubleshooting'),
            page('reference/contributing', 'Contributing'),
          ],
        },
      ],
    }),
  ],
});
