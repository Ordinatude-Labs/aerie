import { afterEach, describe, expect, it, vi } from 'vitest'
import type { Mock } from 'vitest'
import { flushPromises, mount } from '@vue/test-utils'
import { nextTick } from 'vue'
import { VSelect } from 'vuetify/components'
import IntegrationsView from '../IntegrationsView.vue'
import { vuetify } from '../../plugins/vuetify'

function page(overrides: Record<string, unknown> = {}): Record<string, unknown> {
  return {
    connectors: [
      {
        name: 'github',
        kind: 'rest',
        scope_kind: 'project',
        scope_id: 'aerie',
        host: 'api.github.com',
        port: 443,
        path_prefixes: ['/repos', '/orgs'],
        template: '/repos/{owner}/{repo}/issues',
        operations: [
          {
            name: 'list',
            op: 'read',
            method: 'GET',
            template: '/repos/{owner}/{repo}/issues',
          },
          {
            name: 'create',
            op: 'create',
            method: 'POST',
            template: '/repos/{owner}/{repo}/issues',
          },
        ],
        // A value the view must ignore: the route never sends one.
        credential: 'hunter2-the-value',
        read_credential: true,
        write_credential: false,
        allow_private: false,
        allow_delete: false,
        rate_limit: 10,
        rate_window: 60,
        enabled: true,
      },
    ],
    denies: [
      {
        denied: 'host',
        value: 'evil.example',
        note: 'out of scope',
      },
    ],
    presets: [
      {
        id: 'github',
        title: 'GitHub',
        summary: 'Issues and pull requests for a repository.',
        host: 'api.github.com',
        port: 443,
        path_prefixes: ['/repos', '/orgs'],
        scope_kind: 'project',
        operations: [
          {
            name: 'list',
            op: 'read',
            method: 'GET',
            template: '/repos/{owner}/{repo}/issues',
          },
          {
            name: 'create',
            op: 'create',
            method: 'POST',
            template: '/repos/{owner}/{repo}/issues',
          },
        ],
      },
      {
        id: 'zendesk',
        title: 'Zendesk',
        summary: 'Support tickets.',
        host: 'example.zendesk.com',
        port: 443,
        path_prefixes: ['/api/v2'],
        scope_kind: 'queue',
        operations: [
          {
            name: 'list',
            op: 'read',
            method: 'GET',
            template: '/api/v2/tickets',
          },
        ],
      },
    ],
    scopes: ['environment', 'project', 'board', 'queue', 'system'],
    ops: ['read', 'query', 'create', 'update', 'delete', 'webhook'],
    ...overrides,
  }
}

function respond(status: number, body: unknown): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { 'Content-Type': 'application/json' },
  })
}

function mockFetch(...responses: Response[]): Mock<typeof fetch> {
  const fetchImpl = vi.fn<typeof fetch>()
  for (const response of responses) {
    fetchImpl.mockResolvedValueOnce(response)
  }
  vi.stubGlobal('fetch', fetchImpl)
  return fetchImpl
}

async function mountView(): Promise<ReturnType<typeof mount>> {
  const wrapper = mount(IntegrationsView, {
    global: { plugins: [vuetify] },
  })
  await flushPromises()
  return wrapper
}

afterEach(() => {
  vi.unstubAllGlobals()
})

describe('the integrations view', () => {
  it('shows a loading state while the route answers', async () => {
    let answer: (response: Response) => void = () => {}
    const fetchImpl = vi.fn<typeof fetch>(
      () =>
        new Promise<Response>((resolve) => {
          answer = resolve
        }),
    )
    vi.stubGlobal('fetch', fetchImpl)
    const wrapper = await mountView()
    expect(wrapper.find('[data-test="integrations-busy"]').exists()).toBe(true)
    answer(respond(200, page()))
    await flushPromises()
    expect(wrapper.find('[data-test="integrations-busy"]').exists()).toBe(false)
    wrapper.unmount()
  })

  it('says the profile hides integrations and draws no connector rows', async () => {
    mockFetch(
      respond(
        200,
        page({
          on: false,
          hidden: true,
          message: 'The usage profile hides integrations. Nothing was deleted.',
          connectors: [],
          denies: [],
          presets: [],
        }),
      ),
    )
    const wrapper = await mountView()
    expect(wrapper.find('[data-test="integrations-hidden"]').text()).toContain(
      'profile hides integrations',
    )
    expect(wrapper.find('[data-test="integrations-empty"]').exists()).toBe(false)
    expect(wrapper.find('[data-test="integrations-connector"]').exists()).toBe(false)
    wrapper.unmount()
  })

  it('says no connector and no deny entry when both are empty', async () => {
    mockFetch(respond(200, page({ connectors: [], denies: [] })))
    const wrapper = await mountView()
    expect(wrapper.find('[data-test="integrations-empty"]').text()).toContain(
      'aerie-hub connector add',
    )
    expect(wrapper.find('[data-test="integrations-no-denies"]').exists()).toBe(true)
    wrapper.unmount()
  })

  it('shows a connector with its host, scope, prefixes, operations, state, and credential names', async () => {
    mockFetch(respond(200, page()))
    const wrapper = await mountView()
    const row = wrapper.find('[data-test="integrations-connector"]')
    expect(row.text()).toContain('github')
    expect(row.text()).toContain('api.github.com:443')
    expect(row.text()).toContain('project: aerie')
    expect(row.text()).toContain('/repos')
    expect(row.text()).toContain('/orgs')
    expect(row.text()).toContain('list · read')
    expect(row.text()).toContain('GET /repos/{owner}/{repo}/issues')
    expect(row.text()).toContain('create · create')
    expect(row.text()).toContain('POST /repos/{owner}/{repo}/issues')
    expect(row.text()).toContain('enabled')
    expect(row.text()).toContain('read set')
    expect(wrapper.find('[data-test="integrations-ops"]').text()).toContain('webhook')
    expect(wrapper.find('[data-test="integrations-scopes"]').text()).toContain('board')
    wrapper.unmount()
  })

  it('shows the preset names, hosts, and operations the route sends', async () => {
    mockFetch(respond(200, page()))
    const wrapper = await mountView()
    const presets = wrapper.findAll('[data-test="integrations-preset"]')
    expect(presets).toHaveLength(2)
    expect(presets[0]?.text()).toContain('GitHub')
    expect(presets[0]?.text()).toContain('api.github.com:443')
    expect(presets[0]?.text()).toContain('list, create')
    expect(
      presets[0]?.find('[data-test="integrations-preset-operations"]').text(),
    ).toContain('create')
    expect(presets[1]?.text()).toContain('Zendesk')
    wrapper.unmount()
  })

  it('fills the add form from a preset instead of inventing a route', async () => {
    mockFetch(respond(200, page()))
    const wrapper = await mountView()
    await wrapper
      .find('[data-test="integrations-preset-use"]')
      .trigger('click')
    await nextTick()
    expect(wrapper.find('[data-test="integrations-add-form"]').exists()).toBe(true)
    expect(wrapper.find('[data-test="integrations-add-preset"]').text()).toContain('github')
    expect(
      (wrapper.find('[data-test="integrations-add-host"] input').element as HTMLInputElement)
        .value,
    ).toBe('api.github.com')
    wrapper.unmount()
  })

  it('adds a SQL connector with a statement and login from the transport form', async () => {
    const fetchImpl = mockFetch(
      respond(200, page()),
      respond(200, page({ connectors: [], denies: [], presets: [] })),
    )
    const wrapper = await mountView()
    await wrapper.find('[data-test="integrations-add-open"]').trigger('click')
    await nextTick()
    const transport = wrapper
      .findAllComponents(VSelect)
      .find((select) => select.attributes('data-test') === 'integrations-add-transport')
    expect(transport).toBeTruthy()
    transport?.vm.$emit('update:modelValue', 'imap')
    await nextTick()
    await wrapper.find('[data-test="integrations-add-login"] input').setValue('tickets@example.test')
    transport?.vm.$emit('update:modelValue', 'sql')
    await nextTick()
    await wrapper.find('[data-test="integrations-add-name"] input').setValue('tickets')
    await wrapper.find('[data-test="integrations-add-scope-id"] input').setValue('reporting')
    await wrapper.find('[data-test="integrations-add-host"] input').setValue('reporting')
    await wrapper.find('[data-test="integrations-add-port"] input').setValue('5432')
    await wrapper.find('[data-test="integrations-add-statement"] input').setValue('SELECT id FROM tickets')
    await wrapper.find('[data-test="integrations-add-credential"] input').setValue('secret://ci/reporting/dsn')
    await wrapper.find('[data-test="integrations-add-submit"]').trigger('click')
    await flushPromises()
    const sent = JSON.parse(String(fetchImpl.mock.calls[1]?.[1]?.body)) as Record<string, unknown>
    expect(sent.transport).toBe('sql')
    expect(sent.statement).toBe('SELECT id FROM tickets')
    expect(sent.login).toBe('tickets@example.test')
    expect(sent.credential).toBe('secret://ci/reporting/dsn')
    wrapper.unmount()
  })

  it('never shows a credential value, even when the answer carried one', async () => {
    mockFetch(respond(200, page()))
    const wrapper = await mountView()
    expect(wrapper.text()).not.toContain('hunter2-the-value')
    expect(wrapper.find('[data-test="integrations-credential"]').text()).toBe('read set')
    wrapper.unmount()
  })

  it('shows the deny list with each entry and its note', async () => {
    mockFetch(respond(200, page()))
    const wrapper = await mountView()
    const denied = wrapper.find('[data-test="integrations-deny"]')
    expect(denied.text()).toContain('host')
    expect(denied.text()).toContain('evil.example')
    expect(denied.text()).toContain('out of scope')
    wrapper.unmount()
  })

  it('keeps the add, assign, and deny forms behind their buttons', async () => {
    mockFetch(respond(200, page()))
    const wrapper = await mountView()
    expect(wrapper.find('[data-test="integrations-add-form"]').exists()).toBe(false)
    expect(wrapper.find('[data-test="integrations-assign-form"]').exists()).toBe(false)
    expect(wrapper.find('[data-test="integrations-deny-form"]').exists()).toBe(false)
    await wrapper.find('[data-test="integrations-deny-open"]').trigger('click')
    await nextTick()
    expect(wrapper.find('[data-test="integrations-deny-form"]').exists()).toBe(true)
    wrapper.unmount()
  })

  it("shows the hub's own sentence when it refuses a deny", async () => {
    const fetchImpl = mockFetch(
      respond(200, page()),
      respond(403, {
        error: {
          message: 'the window writes connectors from the machine the hub runs on',
        },
      }),
    )
    const wrapper = await mountView()
    await wrapper.find('[data-test="integrations-deny-open"]').trigger('click')
    await nextTick()
    await wrapper.find('[data-test="integrations-deny-value"] input').setValue('evil.example')
    await nextTick()
    await wrapper.find('[data-test="integrations-deny-submit"]').trigger('click')
    await flushPromises()
    expect(wrapper.find('[data-test="integrations-error"]').text()).toContain(
      'the window writes connectors from the machine the hub runs on',
    )
    expect(fetchImpl).toHaveBeenCalledTimes(2)
    wrapper.unmount()
  })
})
