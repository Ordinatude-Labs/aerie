import { afterEach, describe, expect, it, vi } from 'vitest'
import { flushPromises, mount } from '@vue/test-utils'
import WorkspaceView from '../WorkspaceView.vue'
import { vuetify } from '../../plugins/vuetify'
import type { Workspace, WorkspaceVersion } from '../../api/workspace'

function version(overrides: Partial<WorkspaceVersion> = {}): WorkspaceVersion {
  return {
    version: 2,
    hash: 'sha256-2',
    author: 'Ada',
    at: 1_765_000_000,
    when: '2026-12-01 10:00 UTC',
    diff: '@@ -1,1 +1,3 @@\n # Status\n+\n+- one\n',
    ...overrides,
  }
}

function workspace(overrides: Partial<Workspace> = {}): Workspace {
  return {
    on: true,
    hidden: false,
    squads: [{ id: 'squad-1', name: 'Lab' }],
    squad: { id: 'squad-1', name: 'Lab' },
    files: [
      {
        path: 'status.md',
        version: 2,
        hash: 'sha256-2',
        chars: 9,
        author: 'Ada',
        at: 1_765_000_000,
        when: '2026-12-01 10:00 UTC',
      },
      {
        path: 'runbooks/deploy.md',
        version: 1,
        hash: 'sha256-a',
        chars: 6,
        author: '',
        at: 1_765_003_600,
        when: '2026-12-01 11:00 UTC',
      },
    ],
    template: ['board.md', 'decisions.md', 'status.md', 'requests.md'],
    path: 'status.md',
    content: '# Status\n\n- one\n',
    version: 2,
    hash: 'sha256-2',
    diff: '@@ -1,1 +1,3 @@\n # Status\n+\n+- one\n',
    versions: [
      version(),
      version({
        version: 1,
        hash: 'sha256-1',
        when: '2026-12-01 09:00 UTC',
        diff: '--- /dev/null\n+++ b/status.md\n+# Status\n',
      }),
    ],
    message: '',
    ...overrides,
  }
}

function urlOf(input: RequestInfo | URL): string {
  if (typeof input === 'string') {
    return input
  }
  return input instanceof URL ? input.href : input.url
}

function json(body: Workspace, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { 'Content-Type': 'application/json' },
  })
}

function mountPage(): ReturnType<typeof mount> {
  return mount(WorkspaceView, { global: { plugins: [vuetify] } })
}

afterEach(() => {
  vi.unstubAllGlobals()
})

describe('the shared workspace page', () => {
  it('shows a spinner while the route is still answering', async () => {
    let answer: ((response: Response) => void) | undefined
    vi.stubGlobal('fetch', vi.fn(() => new Promise<Response>((resolve) => {
      answer = resolve
    })))

    const wrapper = mountPage()
    await flushPromises()

    expect(wrapper.find('[data-test="workspace-busy"]').exists()).toBe(true)

    answer?.(json(workspace()))
    await flushPromises()
    expect(wrapper.find('[data-test="workspace-busy"]').exists()).toBe(false)
    wrapper.unmount()
  })

  it('says the workspace has no files yet, in the hub\'s words', async () => {
    const message = 'The squad\'s workspace has no files yet. It will hold board.md when a bot writes one.'
    vi.stubGlobal('fetch', vi.fn(async () => json(workspace({
      files: [],
      path: '',
      content: '',
      version: 0,
      hash: '',
      diff: '',
      versions: [],
      message,
    }))))

    const wrapper = mountPage()
    await flushPromises()

    expect(wrapper.find('[data-test="workspace-empty"]').text()).toContain('no files yet')
    expect(wrapper.find('[data-test="workspace-files"]').exists()).toBe(false)
    wrapper.unmount()
  })

  it('shows the hub\'s sentence when the route refuses a path', async () => {
    const message = '"../../etc/passwd" is not a path inside the workspace'
    vi.stubGlobal('fetch', vi.fn(async () => new Response(
      JSON.stringify({ error: { message, type: 'aerie_error', code: 'invalidrequest' } }),
      { status: 400, headers: { 'Content-Type': 'application/json' } },
    )))

    const wrapper = mountPage()
    await flushPromises()

    expect(wrapper.find('[data-test="workspace-error"]').text()).toContain(message)
    wrapper.unmount()
  })

  it('shows the hub\'s sentence when the profile hides the workspace', async () => {
    const message = 'The usage profile hides the shared workspace; Settings → How you work turns it back on. Nothing was deleted.'
    vi.stubGlobal('fetch', vi.fn(async () => json(workspace({
      on: false,
      hidden: true,
      files: [],
      path: '',
      content: '',
      version: 0,
      hash: '',
      diff: '',
      versions: [],
      message,
    }))))

    const wrapper = mountPage()
    await flushPromises()

    expect(wrapper.find('[data-test="workspace-hidden"]').text()).toContain('Nothing was deleted')
    wrapper.unmount()
  })

  it('lists each file with its version, author, size, and time', async () => {
    vi.stubGlobal('fetch', vi.fn(async () => json(workspace())))

    const wrapper = mountPage()
    await flushPromises()

    const files = wrapper.findAll('[data-test="workspace-file"]')
    expect(files).toHaveLength(2)
    const first = files[0]?.text() ?? ''
    expect(first).toContain('status.md')
    expect(first).toContain('2')
    expect(first).toContain('Ada')
    expect(first).toContain('9 chars')
    expect(first).toContain('2026-12-01 10:00 UTC')
    expect(files[1]?.text()).toContain('runbooks/deploy.md')
    expect(files[1]?.text()).toContain('—')
    wrapper.unmount()
  })

  it('shows the selected file\'s text, diff, and history, and walks back a version', async () => {
    const requests: string[] = []
    vi.stubGlobal('fetch', vi.fn(async (input: RequestInfo | URL) => {
      const url = urlOf(input)
      requests.push(url)
      if (url.includes('version=1')) {
        return json(workspace({
          path: 'runbooks/deploy.md',
          content: 'steps\n',
          version: 1,
          hash: 'sha256-a',
          diff: '--- /dev/null\n+++ b/runbooks/deploy.md\n+steps\n',
          versions: [
            version({
              version: 2,
              author: 'Worker',
              hash: 'sha256-b',
              when: '2026-12-01 11:30 UTC',
              diff: '@@ -1,1 +1,2 @@\n steps\n+again\n',
            }),
            version({
              version: 1,
              author: 'Ada',
              hash: 'sha256-a',
              when: '2026-12-01 11:00 UTC',
              diff: '--- /dev/null\n+++ b/runbooks/deploy.md\n+steps\n',
            }),
          ],
        }))
      }
      if (url.includes('path=runbooks%2Fdeploy.md')) {
        return json(workspace({
          path: 'runbooks/deploy.md',
          content: 'steps\nagain\n',
          version: 2,
          hash: 'sha256-b',
          diff: '@@ -1,1 +1,2 @@\n steps\n+again\n',
          versions: [
            version({
              version: 2,
              author: 'Worker',
              hash: 'sha256-b',
              when: '2026-12-01 11:30 UTC',
              diff: '@@ -1,1 +1,2 @@\n steps\n+again\n',
            }),
            version({
              version: 1,
              author: 'Ada',
              hash: 'sha256-a',
              when: '2026-12-01 11:00 UTC',
              diff: '--- /dev/null\n+++ b/runbooks/deploy.md\n+steps\n',
            }),
          ],
        }))
      }
      return json(workspace())
    }))

    const wrapper = mountPage()
    await flushPromises()

    expect(wrapper.find('[data-test="workspace-content"]').text()).toContain('# Status')
    expect(wrapper.find('[data-test="workspace-diff"]').text()).toContain('+- one')
    expect(wrapper.findAll('[data-test="workspace-version"]')).toHaveLength(2)

    await wrapper.findAll('[data-test="workspace-file"]')[1]?.trigger('click')
    await flushPromises()

    expect(requests.some((url) => url.includes('path=runbooks%2Fdeploy.md'))).toBe(true)
    expect(wrapper.find('[data-test="workspace-selected"]').text()).toContain('runbooks/deploy.md')
    expect(wrapper.find('[data-test="workspace-content"]').text()).toContain('steps')
    expect(wrapper.find('[data-test="workspace-diff"]').text()).toContain('+again')

    await wrapper.find('[data-test="workspace-show-version"]').trigger('click')
    await flushPromises()

    expect(requests.some((url) => url.includes('version=1'))).toBe(true)
    expect(wrapper.find('[data-test="workspace-content"]').text()).toBe('steps')
    wrapper.unmount()
  })
})
