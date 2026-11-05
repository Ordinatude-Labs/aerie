import { describe, expect, it } from 'vitest'
import { flushPromises, mount } from '@vue/test-utils'
import TeamsView from '../TeamsView.vue'
import { vuetify } from '../../plugins/vuetify'
import type { AdminClient, AdminTeam } from '../../api/admin'

function team(overrides: Partial<AdminTeam> = {}): AdminTeam {
  return {
    id: 'team-1',
    name: 'Lab',
    slug: 'lab',
    members: [
      {
        member: 'member-1',
        user: 'user-1',
        name: 'Ada',
        status: 'active',
        joined_at: 1_700_000_000,
      },
    ],
    invitations: [
      {
        invitation: 'invitation-1',
        role: 'reviewer',
        scope_type: 'project',
        scope_id: 'p-1',
        expires_at: 1_700_003_600,
        accepted: false,
        revoked: false,
      },
    ],
    roles: [
      {
        role: 'role-1',
        name: 'reviewer',
        builtin: false,
        permissions: ['review.comment'],
      },
    ],
    ...overrides,
  }
}

function fakeClient(teams: AdminTeam[]): AdminClient {
  return {
    status: () => Promise.reject(new Error('the teams page does not read the status')),
    machines: () => Promise.reject(new Error('the teams page does not read machines')),
    desktops: () => Promise.reject(new Error('the teams page does not read desktops')),
    jobs: () => Promise.reject(new Error('the teams page does not read jobs')),
    audit: () => Promise.reject(new Error('the teams page does not read the audit log')),
    secrets: () => Promise.reject(new Error('this page does not read secrets')),
    captures: () => Promise.reject(new Error('this view does not read the captures')),
    addProvider: () => Promise.reject(new Error('this view does not add providers')),
    teams: () => Promise.resolve(teams),
  }
}

async function mountView(client: AdminClient): Promise<ReturnType<typeof mount>> {
  const wrapper = mount(TeamsView, {
    props: { client },
    global: { plugins: [vuetify] },
  })
  await flushPromises()
  return wrapper
}

describe('the teams view', () => {
  it('names each member, its invitation state, and its roles', async () => {
    const wrapper = await mountView(fakeClient([team()]))
    const text = wrapper.text()
    expect(text).toContain('Lab')
    expect(text).toContain('Ada')
    expect(wrapper.findAll('[data-test="teams-member-status"]')[0]?.text()).toBe('active')
    expect(text).toContain('open')
    expect(text).toContain('reviewer')
    expect(text).toContain('this team')
    expect(text).toContain('review.comment')
  })

  it('never shows a token, because the store does not return one', async () => {
    // The fake returns exactly what the route returns: a token is not a field.
    const wrapper = await mountView(fakeClient([team()]))
    const view = wrapper.find('[data-test="teams-view"]')
    expect(view.html()).not.toContain('token')
    expect(view.html().toLowerCase()).not.toContain('hash')
    expect(wrapper.find('[data-test="teams-invitation"]').text()).not.toContain('secret')
  })

  it('says how a team is made when there is none', async () => {
    const wrapper = await mountView(fakeClient([]))
    expect(wrapper.find('[data-test="teams-empty"]').text()).toContain('aerie-hub team create')
  })
})
