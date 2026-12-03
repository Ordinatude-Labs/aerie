import { describe, expect, it, vi } from 'vitest'
import type { Mock } from 'vitest'
import { flushPromises, mount } from '@vue/test-utils'
import { nextTick } from 'vue'
import PacksView from '../PacksView.vue'
import { vuetify } from '../../plugins/vuetify'
import { createHttpPacksClient } from '../../api/packs'
import type {
  InstalledPack,
  PackContent,
  PacksClient,
  PacksPage,
  ShippedPack,
} from '../../api/packs'

function content(overrides: Partial<PackContent> = {}): PackContent {
  return {
    id: 'generic',
    name: 'Generic',
    version: '1.0.0',
    description: 'No domain assumptions.',
    roles: [
      {
        id: 'reviewer',
        title: 'Reviewer',
        instructions: 'Cite the part of the work you are judging.',
      },
    ],
    aliases: [{ alias: 'critic', role: 'reviewer' }],
    task_types: [
      {
        id: 'change',
        title: 'Change',
        evidence: ['a diff, or the state before and the state after', 'the result of verifying it'],
      },
    ],
    workspace_files: [{ path: 'NOTES.md', content: '# Notes\n' }],
    prompts: [{ id: 'cite-sources', text: 'Cite where every fact came from.' }],
    checklists: [{ id: 'finish-a-task', items: ['the evidence is attached'] }],
    connector_presets: [
      {
        name: 'a-service-you-use',
        host: 'api.example.test',
        path_prefixes: [],
        credential: 'EXAMPLE_TOKEN',
        enabled: false,
      },
    ],
    sandbox_profile: { name: 'generic', network: 'hub' },
    example_routines: [
      { name: 'what-is-waiting', instructions: 'List what is waiting.', enabled: false },
    ],
    ...overrides,
  }
}

function shipped(overrides: Partial<ShippedPack> = {}): ShippedPack {
  return {
    id: 'generic',
    name: 'Generic',
    version: '1.0.0',
    description: 'No domain assumptions: roles, task types with their evidence, and files.',
    installed: false,
    signed: false,
    source: 'built-in',
    content: content(),
    ...overrides,
  }
}

function installed(overrides: Partial<InstalledPack> = {}): InstalledPack {
  return {
    id: 'row-1',
    pack_id: 'generic',
    name: 'Generic',
    version: '1.0.0',
    source: 'built-in',
    sha256: 'ab'.repeat(32),
    signed: false,
    key_id: '',
    state: 'proposed',
    enabled: false,
    installed_at: 1_700_000_000,
    approved_by: null,
    approved_at: null,
    content: content(),
    ...overrides,
  }
}

function json(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { 'Content-Type': 'application/json' },
  })
}

function page(overrides: Partial<PacksPage> = {}): PacksPage {
  return { packs: [], built_in: [shipped()], ...overrides }
}

function clientWith(fetchImpl: typeof fetch): PacksClient {
  return createHttpPacksClient({ baseUrl: '', fetchImpl })
}

async function mountPage(
  answer: PacksPage,
  post?: (body: unknown) => Response,
): Promise<{ wrapper: ReturnType<typeof mount>; fetchImpl: Mock<typeof fetch> }> {
  const fetchImpl = vi.fn<typeof fetch>(async (_url, init) => {
    if ((init?.method ?? 'GET') === 'GET') {
      return json(answer)
    }
    const body: unknown = init?.body == null ? null : JSON.parse(String(init.body))
    return post?.(body) ?? json({ message: 'done', packs: [] })
  })
  const wrapper = mount(PacksView, {
    props: { client: clientWith(fetchImpl) },
    global: { plugins: [vuetify] },
  })
  await flushPromises()
  return { wrapper, fetchImpl }
}

describe('the packs view', () => {
  it('shows a loading state before the route answers', async () => {
    const fetchImpl = vi.fn<typeof fetch>(() => new Promise<Response>(() => {}))
    const wrapper = mount(PacksView, {
      props: { client: clientWith(fetchImpl) },
      global: { plugins: [vuetify] },
    })
    await nextTick()
    expect(wrapper.find('[data-test="packs-busy"]').exists()).toBe(true)
    wrapper.unmount()
  })

  it('says there are no packs when the build ships none and none is installed', async () => {
    const { wrapper } = await mountPage({ packs: [], built_in: [] })
    expect(wrapper.find('[data-test="packs-empty"]').text()).toContain('No packs')
    expect(wrapper.find('[data-test="packs-no-shipped"]').exists()).toBe(true)
    expect(wrapper.find('[data-test="packs-none-installed"]').text()).toContain('proposal')
  })

  it('shows the hub refusal sentence when an action is refused', async () => {
    const { wrapper } = await mountPage(
      page({ packs: [installed()] }),
      () =>
        json(
          {
            error: {
              message: 'the pack row row-1 is not one this hub can approve',
              code: 'not_found',
            },
          },
          404,
        ),
    )
    await wrapper.find('[data-test="packs-approve"]').trigger('click')
    await flushPromises()
    expect(wrapper.find('[data-test="packs-error"]').text()).toContain(
      'the pack row row-1 is not one this hub can approve',
    )
    expect(wrapper.find('[data-test="packs-message"]').exists()).toBe(false)
  })

  it('lists a shipped pack, its evidence, its roles, and that it grants nothing', async () => {
    const { wrapper } = await mountPage(page())
    const text = wrapper.text()
    expect(wrapper.find('[data-test="packs-note"]').text()).toContain('It grants nothing')
    expect(text).toContain('Generic')
    expect(text).toContain('version 1.0.0')
    expect(wrapper.find('[data-test="packs-shipped-signature"]').text()).toContain('unsigned')
    expect(wrapper.find('[data-test="packs-shipped-signature"]').attributes('data-signed')).toBe(
      'false',
    )
    expect(wrapper.find('[data-test="packs-shipped-state"]').text()).toContain('not installed')
    expect(wrapper.find('[data-test="packs-role"]').text()).toContain('Reviewer')
    expect(wrapper.find('[data-test="packs-task-type"]').text()).toContain('Change')
    expect(wrapper.find('[data-test="packs-evidence"]').text()).toContain('a diff')
    expect(wrapper.find('[data-test="packs-install"]').exists()).toBe(true)
  })

  it('installs a shipped pack only through the explicit button and shows the hub sentence', async () => {
    const row = installed()
    const { wrapper, fetchImpl } = await mountPage(page(), () =>
      json({
        pack: row,
        message: 'the pack generic 1.0.0 is proposed, and nothing it says takes effect yet',
        packs: [row],
      }),
    )
    await wrapper.find('[data-test="packs-install"]').trigger('click')
    await flushPromises()
    const call = fetchImpl.mock.calls.find(([, init]) => init?.method === 'POST')
    expect(JSON.parse(String(call?.[1]?.body))).toEqual({ action: 'install', pack: 'generic' })
    expect(wrapper.find('[data-test="packs-message"]').text()).toContain('is proposed')
    expect(wrapper.find('[data-test="packs-shipped-state"]').text()).toContain('installed')
    expect(wrapper.find('[data-test="packs-installed-0"]').text()).toContain('proposed')
  })

  it('shows an installed and enabled pack with its content and the ways back', async () => {
    const { wrapper } = await mountPage(
      page({
        packs: [
          installed({
            state: 'approved',
            enabled: true,
            approved_by: 'owner',
            approved_at: 1_700_000_100,
            signed: true,
            source: 'file',
            key_id: '0123456789abcdef',
          }),
        ],
      }),
    )
    const row = wrapper.find('[data-test="packs-installed-0"]')
    expect(row.find('[data-test="packs-signature"]').text()).toContain('signed')
    expect(row.find('[data-test="packs-signature"]').attributes('data-signed')).toBe('true')
    expect(row.find('[data-test="packs-content"]').exists()).toBe(true)
    expect(row.find('[data-test="packs-state"]').text()).toBe('enabled')
    expect(row.text()).toContain('approved by owner')
    expect(row.find('[data-test="packs-evidence"]').text()).toContain('a diff')
    expect(row.find('[data-test="packs-disable"]').exists()).toBe(true)
    expect(row.find('[data-test="packs-remove"]').exists()).toBe(true)
    expect(row.find('[data-test="packs-approve"]').exists()).toBe(false)
    expect(row.find('[data-test="packs-enable"]').exists()).toBe(false)
  })
})
