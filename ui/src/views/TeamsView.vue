<script setup lang="ts">
/**
 * The teams page.
 *
 * It reads one route and shows what it gets: each team, who is in it, what they
 * were offered, and the roles the team can use. There is no editing here, and
 * that is deliberate — the admin surface is read only, and a membership or a
 * grant is changed from the command line where the operator is named and the
 * change is audited.
 *
 * Two things are worth noticing in what the page does *not* show. An invitation
 * appears by state, role, scope, and expiry, and never by token: the token was
 * printed once to the person who created it, and nothing can print it again. And
 * a private conversation of another member does not exist on this page at all,
 * because visibility is decided in the store and not in a template.
 */
import { computed, onMounted, ref } from 'vue'
import {
  VAlert,
  VBtn,
  VCard,
  VCardText,
  VCardTitle,
  VChip,
  VContainer,
  VProgressCircular,
  VTable,
  VTextField,
} from 'vuetify/components'
import { createHttpAdminClient } from '../api/admin'
import type { AdminClient, AdminTeam } from '../api/admin'
import { apiConfig } from '../api/config'

const props = defineProps<{ client?: AdminClient }>()

const config = apiConfig()
const tokenInput = ref<string>('')
const client = ref<AdminClient | null>(props.client ?? null)
const teams = ref<AdminTeam[]>([])
const busy = ref<boolean>(false)
const error = ref<string>('')
const loaded = ref<boolean>(false)

const needsKey = computed<boolean>(() => props.client == null && client.value == null)

/** Load the teams once a client exists. */
async function load(): Promise<void> {
  const reader = client.value
  if (reader == null) {
    return
  }
  busy.value = true
  error.value = ''
  try {
    teams.value = await reader.teams()
    loaded.value = true
  } catch (error_) {
    error.value = error_ instanceof Error ? error_.message : 'the teams read failed'
  } finally {
    busy.value = false
  }
}

/** Use the key that was typed. */
async function useKey(): Promise<void> {
  const token = tokenInput.value.trim()
  if (token === '') {
    error.value = 'Enter an admin API key.'
    return
  }
  client.value = createHttpAdminClient({ baseUrl: config.baseUrl, token })
  tokenInput.value = ''
  await load()
}

/** The chip colour for a membership state. */
function statusColour(status: string): string {
  switch (status) {
    case 'active':
      return 'success'
    case 'invited':
      return 'info'
    case 'suspended':
      return 'warning'
    default:
      return 'default'
  }
}

/** What an invitation is doing: open, accepted, or revoked. */
function invitationState(team: AdminTeam, index: number): string {
  const invitation = team.invitations[index]
  if (invitation == null) {
    return 'unknown'
  }
  if (invitation.accepted) {
    return 'accepted'
  }
  if (invitation.revoked) {
    return 'revoked'
  }
  return 'open'
}

/** The permissions a role holds, as one line. */
function permissionsText(permissions: string[]): string {
  return permissions.length === 0 ? 'none' : permissions.join(', ')
}

onMounted(load)
</script>

<template>
  <VContainer data-test="teams-view">
    <VCard>
      <VCardTitle>Teams</VCardTitle>
      <VCardText>
        <VAlert
          v-if="needsKey"
          type="info"
          variant="tonal"
          data-test="teams-need-key"
        >
          This page reads the admin surface, which needs an API key with the admin
          role. Issue one with <code>aerie-hub apikey new --admin</code>.
        </VAlert>
        <div
          v-if="needsKey"
          class="d-flex ga-2 align-center mt-3"
        >
          <VTextField
            v-model="tokenInput"
            data-test="teams-key"
            label="Admin API key"
            density="compact"
            type="password"
            autocomplete="off"
          />
          <VBtn
            data-test="teams-use-key"
            @click="useKey"
          >
            Use key
          </VBtn>
        </div>

        <VAlert
          v-if="error !== ''"
          type="error"
          variant="tonal"
          class="mt-3"
          data-test="teams-error"
        >
          {{ error }}
        </VAlert>

        <VProgressCircular
          v-if="busy"
          indeterminate
          class="mt-3"
          data-test="teams-busy"
        />

        <p
          v-if="loaded && teams.length === 0"
          class="mt-3"
          data-test="teams-empty"
        >
          No teams. One is created with <code>aerie-hub team create</code>.
        </p>

        <section
          v-for="(team, index) in teams"
          :key="team.id"
          class="mt-6"
          :data-test="`teams-team-${index}`"
        >
          <h2 class="text-h6">
            {{ team.name }}
            <span class="text-body-2 text-medium-emphasis">({{ team.slug }})</span>
          </h2>

          <h3 class="text-subtitle-1 mt-3">
            Members
          </h3>
          <VTable
            density="compact"
            :data-test="`teams-members-${index}`"
          >
            <thead>
              <tr>
                <th scope="col">Member</th>
                <th scope="col">Status</th>
                <th scope="col">Joined</th>
              </tr>
            </thead>
            <tbody>
              <tr
                v-for="member in team.members"
                :key="member.member"
                data-test="teams-member"
              >
                <td>{{ member.name === '' ? member.user : member.name }}</td>
                <td>
                  <VChip
                    :color="statusColour(member.status)"
                    size="small"
                    data-test="teams-member-status"
                  >
                    {{ member.status }}
                  </VChip>
                </td>
                <td>{{ new Date(member.joined_at * 1000).toLocaleString() }}</td>
              </tr>
            </tbody>
          </VTable>

          <h3 class="text-subtitle-1 mt-4">
            Invitations
          </h3>
          <p
            v-if="team.invitations.length === 0"
            class="text-body-2"
            :data-test="`teams-no-invitations-${index}`"
          >
            None. An invitation is created with
            <code>aerie-hub team invite</code>, and its token prints once.
          </p>
          <VTable
            v-else
            density="compact"
            :data-test="`teams-invitations-${index}`"
          >
            <thead>
              <tr>
                <th scope="col">State</th>
                <th scope="col">Role</th>
                <th scope="col">Scope</th>
                <th scope="col">Expires</th>
              </tr>
            </thead>
            <tbody>
              <tr
                v-for="(invitation, at) in team.invitations"
                :key="invitation.invitation"
                data-test="teams-invitation"
              >
                <td>{{ invitationState(team, at) }}</td>
                <td>{{ invitation.role }}</td>
                <td>{{ invitation.scope_type }} {{ invitation.scope_id }}</td>
                <td>{{ new Date(invitation.expires_at * 1000).toLocaleString() }}</td>
              </tr>
            </tbody>
          </VTable>

          <h3 class="text-subtitle-1 mt-4">
            Roles
          </h3>
          <VTable
            density="compact"
            :data-test="`teams-roles-${index}`"
          >
            <thead>
              <tr>
                <th scope="col">Role</th>
                <th scope="col">Source</th>
                <th scope="col">Permissions</th>
              </tr>
            </thead>
            <tbody>
              <tr
                v-for="role in team.roles"
                :key="role.role"
                data-test="teams-role"
              >
                <td>{{ role.name }}</td>
                <td>{{ role.builtin ? 'seeded' : 'this team' }}</td>
                <td class="text-body-2">
                  {{ permissionsText(role.permissions) }}
                </td>
              </tr>
            </tbody>
          </VTable>
        </section>
      </VCardText>
    </VCard>
  </VContainer>
</template>
