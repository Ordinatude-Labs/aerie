import { describe, expect, it } from 'vitest'
import { flushPromises, mount } from '@vue/test-utils'
import SquadView from '../SquadView.vue'
import { vuetify } from '../../plugins/vuetify'
import type { BoardPage, BoardTask, SquadPage } from '../../api/squad'

/**
 * The page reads the loopback routes through `fetch`, so the tests replace it.
 * The stub records every request so a test can ask which squad the page named
 * and what an action sent.
 */
interface Reply {
  status?: number
  body: unknown
}

interface Calls {
  url: string
  init: RequestInit
}

function stub(
  answer: (url: string, init: RequestInit) => Reply,
): { calls: Calls[] } {
  const calls: Calls[] = []
  globalThis.fetch = (async (url: string, init: RequestInit = {}) => {
    calls.push({ url: String(url), init })
    const reply = answer(String(url), init)
    return new Response(JSON.stringify(reply.body), {
      status: reply.status ?? 200,
    })
  }) as unknown as typeof fetch
  return { calls }
}

function squadPage(overrides: Partial<SquadPage> = {}): SquadPage {
  return {
    on: true,
    hidden: false,
    squads: [
      { id: 'squad-1', name: 'Alpha' },
      { id: 'squad-2', name: 'Beta' },
    ],
    squad: { id: 'squad-1', name: 'Alpha' },
    members: [
      { id: 'bot-1', name: 'Ada', role: 'worker', supervisor: true },
      { id: 'bot-2', name: 'Bo', role: 'reviewer', supervisor: false },
    ],
    roles: ['coordinator', 'planner', 'worker', 'reviewer'],
    message: '',
    ...overrides,
  }
}

function task(overrides: Partial<BoardTask> = {}): BoardTask {
  return {
    id: 'task-1',
    title: 'Write the parser',
    description: '',
    state: 'open',
    priority: 'normal',
    owner: '',
    evidence: '',
    blocker: '',
    unblock_owner: '',
    needs_verification: false,
    verified_by: '',
    task_type: '',
    required_role: '',
    type_title: '',
    required_evidence: [],
    ...overrides,
  }
}

function boardPage(overrides: Partial<BoardPage> = {}): BoardPage {
  return {
    on: true,
    hidden: false,
    squad: 'squad-1',
    board: 'Alpha board',
    states: ['open', 'assigned', 'active', 'blocked', 'done', 'cancelled'],
    tasks: [
      task(),
      task({
        id: 'task-2',
        title: 'Review the parser',
        state: 'active',
        priority: 'high',
        owner: 'Ada',
        evidence: 'cargo test parser',
        needs_verification: true,
      }),
      task({
        id: 'task-3',
        title: 'Ship it',
        state: 'blocked',
        owner: 'Bo',
        blocker: 'the parser is not ready',
        unblock_owner: 'Ada',
      }),
    ],
    message: '',
    ...overrides,
  }
}

async function mountView(): Promise<ReturnType<typeof mount>> {
  const wrapper = mount(SquadView, { global: { plugins: [vuetify] } })
  await flushPromises()
  return wrapper
}

describe('the squad view', () => {
  it('shows a spinner while the reads are in flight', async () => {
    // A read that never answers keeps the page in its loading state, which is
    // the state the spinner is for.
    globalThis.fetch = (() => new Promise(() => {})) as unknown as typeof fetch
    const wrapper = mount(SquadView, { global: { plugins: [vuetify] } })
    await wrapper.vm.$nextTick()
    expect(wrapper.find('[data-test="squad-busy"]').exists()).toBe(true)
    wrapper.unmount()
  })

  it('says there is no squad yet, and offers the create control', async () => {
    stub((url, init) => {
      if (init.method === 'GET' && url === '/squad') {
        return {
          body: squadPage({
            squads: [],
            squad: null,
            members: [],
            message: 'There is no squad yet; a profile with squads on makes one.',
          }),
        }
      }
      throw new Error(`unexpected request ${init.method ?? 'GET'} ${url}`)
    })
    const wrapper = await mountView()
    expect(wrapper.find('[data-test="squad-empty"]').text()).toContain(
      'There is no squad yet',
    )
    expect(wrapper.find('[data-test="squad-create"]').exists()).toBe(true)
    expect(wrapper.find('[data-test="squad-selected"]').exists()).toBe(false)
    wrapper.unmount()
  })

  it('shows the squads, the members with their roles and supervisor, and the board by state', async () => {
    const { calls } = stub((url, init) => {
      if (init.method === 'GET' && url === '/squad') {
        return { body: squadPage() }
      }
      if (init.method === 'GET' && url === '/board?squad=squad-1') {
        return { body: boardPage() }
      }
      throw new Error(`unexpected request ${init.method ?? 'GET'} ${url}`)
    })
    const wrapper = await mountView()
    const text = wrapper.text()
    expect(text).toContain('Alpha')
    expect(text).toContain('Beta')
    expect(text).toContain('Ada')
    expect(text).toContain('Bo')
    expect(wrapper.findAll('[data-test="squad-member-role"]')[0]?.text()).toBe(
      'worker',
    )
    expect(wrapper.findAll('[data-test="squad-member-role"]')[1]?.text()).toBe(
      'reviewer',
    )
    expect(
      wrapper.find('[data-test="squad-member-supervisor"]').text(),
    ).toBe('supervisor')
    expect(text).toContain('Write the parser')
    expect(text).toContain('Review the parser')
    expect(text).toContain('Ship it')
    expect(text).toContain('evidence: cargo test parser')
    expect(text).toContain('blocked: the parser is not ready')
    expect(text).toContain('unblock owner Ada')
    expect(wrapper.findAll('[data-test="squad-board-column"]').length).toBe(6)
    // The board read names the squad it is drawing, rather than assuming the
    // route's default is the one the page selected.
    expect(calls.map((call) => call.url)).toContain('/board?squad=squad-1')
    // Nothing on the page is a credential: the routes return none.
    expect(wrapper.html().toLowerCase()).not.toContain('token')
    wrapper.unmount()
  })

  it('reads the squad a person picks by naming it in the query', async () => {
    const { calls } = stub((url, init) => {
      if (init.method === 'GET' && url === '/squad') {
        return { body: squadPage() }
      }
      if (init.method === 'GET' && url === '/board?squad=squad-1') {
        return { body: boardPage() }
      }
      if (init.method === 'GET' && url === '/squad?squad=squad-2') {
        return {
          body: squadPage({
            squad: { id: 'squad-2', name: 'Beta' },
            members: [{ id: 'bot-3', name: 'Cy', role: 'planner', supervisor: false }],
          }),
        }
      }
      if (init.method === 'GET' && url === '/board?squad=squad-2') {
        return { body: boardPage({ squad: 'squad-2', tasks: [] }) }
      }
      throw new Error(`unexpected request ${init.method ?? 'GET'} ${url}`)
    })
    const wrapper = await mountView()
    const options = wrapper.findAll('[data-test="squad-option"]')
    await options[1]?.trigger('click')
    await flushPromises()
    expect(wrapper.find('[data-test="squad-selected-name"]').text()).toBe('Beta')
    expect(wrapper.text()).toContain('Cy')
    expect(calls.map((call) => call.url)).toEqual(
      expect.arrayContaining(['/squad?squad=squad-2', '/board?squad=squad-2']),
    )
    wrapper.unmount()
  })

  it('shows the hub sentence when it refuses a squad', async () => {
    const { calls } = stub((url, init) => {
      if (init.method === 'GET' && url === '/squad') {
        return { body: squadPage() }
      }
      if (init.method === 'GET' && url === '/board?squad=squad-1') {
        return { body: boardPage() }
      }
      if (init.method === 'POST' && url === '/squad') {
        return {
          status: 403,
          body: {
            error: {
              message:
                'you already have 3 squads; the cap is 3, set by the squad_cap setting',
            },
          },
        }
      }
      throw new Error(`unexpected request ${init.method ?? 'GET'} ${url}`)
    })
    const wrapper = await mountView()
    await wrapper.find('[data-test="squad-new-name"] input').setValue('Gamma')
    await wrapper.find('[data-test="squad-create-button"]').trigger('click')
    await flushPromises()
    expect(wrapper.find('[data-test="squad-error"]').text()).toContain(
      'the cap is 3',
    )
    const post = calls.find((call) => call.init.method === 'POST')
    expect(post).toBeDefined()
    expect(typeof post?.init.body).toBe('string')
    expect(JSON.parse(post?.init.body as string)).toEqual({
      action: 'create',
      name: 'Gamma',
    })
    wrapper.unmount()
  })

  it('shows a hidden squad surface as the profile sentence and writes nothing', async () => {
    stub((url, init) => {
      if (init.method === 'GET' && url === '/squad') {
        return {
          body: squadPage({
            on: false,
            hidden: true,
            squads: [],
            squad: null,
            members: [],
            message:
              'The usage profile hides squads; Settings → How you work turns them back on. Nothing was deleted.',
          }),
        }
      }
      throw new Error(`unexpected request ${init.method ?? 'GET'} ${url}`)
    })
    const wrapper = await mountView()
    expect(wrapper.find('[data-test="squad-hidden"]').text()).toContain(
      'hides squads',
    )
    expect(wrapper.find('[data-test="squad-create"]').exists()).toBe(false)
    expect(wrapper.find('[data-test="squad-members"]').exists()).toBe(false)
    wrapper.unmount()
  })
})
