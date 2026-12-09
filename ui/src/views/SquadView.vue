<script setup lang="ts">
/**
 * The squad page.
 *
 * It shows the squads a person can pick, the selected squad's bots with the role
 * each carries and which one supervises, and that squad's task board grouped by
 * state. The routes are the hub's loopback ones: `/squad` reads the squads and
 * changes a membership, and `/board` reads the tasks. The page sends no key —
 * the hub trusts the machine it runs on — and there is nothing here that could
 * show a credential, because the routes return none.
 *
 * A write is always a button a person presses. The hub refuses one in its own
 * sentence, and that sentence is what the page shows: the cap, a second
 * supervisor, a bot that is not a member, or a hidden surface all arrive as
 * words rather than as a status code the page invents a message for.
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
import { createHttpSquadClient } from '../api/squad'
import type {
  BoardPage,
  BoardTask,
  SquadAction,
  SquadClient,
  SquadMember,
  SquadPage,
} from '../api/squad'
import { apiConfig } from '../api/config'

const props = defineProps<{ client?: SquadClient }>()

const config = apiConfig()
const client: SquadClient =
  props.client ?? createHttpSquadClient({ baseUrl: config.baseUrl })

const page = ref<SquadPage | null>(null)
const board = ref<BoardPage | null>(null)
const busy = ref<boolean>(false)
const writing = ref<boolean>(false)
const error = ref<string>('')
const boardError = ref<string>('')
const loaded = ref<boolean>(false)
const newName = ref<string>('')
const memberName = ref<string>('')

const selected = computed(() => page.value?.squad ?? null)
const hidden = computed<boolean>(() => page.value?.hidden === true)
const canWrite = computed<boolean>(() => page.value?.on === true)
const message = computed<string>(() => page.value?.message ?? '')

/**
 * The board's columns, in the order the hub serves its states. A task whose
 * state the route did not name still appears, rather than being dropped from a
 * page that would then quietly disagree with the store.
 */
const columns = computed<{ state: string; tasks: BoardTask[] }[]>(() => {
  const tasks = board.value?.tasks ?? []
  const states = [...(board.value?.states ?? [])]
  for (const task of tasks) {
    if (!states.includes(task.state)) {
      states.push(task.state)
    }
  }
  return states.map((state) => ({
    state,
    tasks: tasks.filter((task) => task.state === state),
  }))
})

/** Reads the squads, then the selected one's board. */
async function refresh(squad?: string): Promise<void> {
  busy.value = true
  error.value = ''
  try {
    const next = await client.read(squad)
    page.value = next
    loaded.value = true
    await readBoard(next.squad?.id)
  } catch (error_) {
    error.value = error_ instanceof Error ? error_.message : 'the squad read failed'
  } finally {
    busy.value = false
  }
}

/** Reads one board without letting its failure hide the squad that was read. */
async function readBoard(squad: string | undefined): Promise<void> {
  boardError.value = ''
  board.value = null
  if (squad == null) {
    return
  }
  try {
    board.value = await client.board(squad)
  } catch (error_) {
    boardError.value =
      error_ instanceof Error ? error_.message : 'the board read failed'
  }
}

/** Reports one membership action and redraws from the hub's answer. */
async function act(action: SquadAction): Promise<void> {
  const current = page.value
  if (current == null || !current.on) {
    return
  }
  writing.value = true
  error.value = ''
  try {
    // Create makes a new squad, so it names none: every other action acts on
    // the squad the page has selected.
    const squad = action.action === 'create' ? undefined : current.squad?.id
    const next = await client.act(squad, action)
    page.value = next
    await readBoard(next.squad?.id)
  } catch (error_) {
    error.value =
      error_ instanceof Error ? error_.message : 'the squad change failed'
  } finally {
    writing.value = false
  }
}

/** Creates a squad from the name typed. */
async function createSquad(): Promise<void> {
  const name = newName.value.trim()
  if (name === '') {
    error.value = 'Enter a squad name.'
    return
  }
  await act({ action: 'create', name })
  newName.value = ''
}

/** Puts a bot in the selected squad, moving it when it was in another. */
async function addMember(): Promise<void> {
  if (selected.value == null) {
    error.value = 'Create or select a squad first.'
    return
  }
  const bot = memberName.value.trim()
  if (bot === '') {
    error.value = 'Enter the bot to add.'
    return
  }
  await act({ action: 'join', bot })
  memberName.value = ''
}

/** Takes a bot out of the squad. The hub says what happened to the squad. */
async function removeMember(member: SquadMember): Promise<void> {
  await act({ action: 'remove', bot: member.id })
}

/** Makes a member the squad's one supervisor. The hub refuses a second one. */
async function supervise(member: SquadMember): Promise<void> {
  await act({ action: 'supervisor', bot: member.id })
}

onMounted(() => {
  void refresh()
})
</script>

<template>
  <VContainer data-test="squad-view">
    <VCard>
      <VCardTitle>Squads</VCardTitle>
      <VCardText>
        <VAlert
          v-if="error !== ''"
          type="error"
          variant="tonal"
          class="mb-3"
          data-test="squad-error"
        >
          {{ error }}
        </VAlert>

        <div
          v-if="busy"
          class="d-flex justify-center my-4"
          data-test="squad-busy"
        >
          <VProgressCircular indeterminate />
        </div>

        <VAlert
          v-if="hidden"
          type="info"
          variant="tonal"
          data-test="squad-hidden"
        >
          {{ message }}
        </VAlert>

        <p
          v-if="loaded && !hidden && page != null && page.squads.length === 0"
          class="text-body-2"
          data-test="squad-empty"
        >
          {{ message }}
        </p>

        <template v-if="loaded && !hidden && page != null">
          <div
            v-if="page.squads.length > 0"
            class="d-flex flex-wrap ga-2 mt-3"
            data-test="squad-list"
          >
            <VBtn
              v-for="squad in page.squads"
              :key="squad.id"
              :variant="selected?.id === squad.id ? 'flat' : 'outlined'"
              size="small"
              data-test="squad-option"
              @click="refresh(squad.id)"
            >
              {{ squad.name }}
            </VBtn>
          </div>

          <p
            v-if="message !== ''"
            class="text-body-2 text-medium-emphasis mt-3"
            data-test="squad-message"
          >
            {{ message }}
          </p>

          <VCard
            variant="outlined"
            class="mt-4"
            data-test="squad-create"
          >
            <VCardTitle class="text-subtitle-1">
              New squad
            </VCardTitle>
            <VCardText>
              <div class="d-flex ga-2 align-center">
                <VTextField
                  v-model="newName"
                  data-test="squad-new-name"
                  label="Squad name"
                  density="compact"
                  hide-details
                />
                <VBtn
                  data-test="squad-create-button"
                  :disabled="writing"
                  @click="createSquad"
                >
                  Create squad
                </VBtn>
              </div>
              <p class="text-caption mt-2">
                The hub caps squads per person and says so when it refuses one.
              </p>
            </VCardText>
          </VCard>

          <section
            v-if="selected != null"
            class="mt-6"
            data-test="squad-selected"
          >
            <h2
              class="text-h6"
              data-test="squad-selected-name"
            >
              {{ selected.name }}
            </h2>

            <h3 class="text-subtitle-1 mt-3">
              Members
            </h3>
            <p
              v-if="page.members.length === 0"
              class="text-body-2"
              data-test="squad-no-members"
            >
              This squad has no bots.
            </p>
            <VTable
              v-else
              density="compact"
              data-test="squad-members"
            >
              <thead>
                <tr>
                  <th scope="col">Bot</th>
                  <th scope="col">Role</th>
                  <th scope="col">Supervisor</th>
                  <th scope="col" />
                </tr>
              </thead>
              <tbody>
                <tr
                  v-for="member in page.members"
                  :key="member.id"
                  data-test="squad-member"
                >
                  <td>{{ member.name }}</td>
                  <td data-test="squad-member-role">
                    {{ member.role === '' ? 'no role' : member.role }}
                  </td>
                  <td>
                    <VChip
                      v-if="member.supervisor"
                      color="info"
                      size="small"
                      data-test="squad-member-supervisor"
                    >
                      supervisor
                    </VChip>
                    <span
                      v-else
                      class="text-medium-emphasis"
                    >—</span>
                  </td>
                  <td class="text-right">
                    <VBtn
                      v-if="canWrite && !member.supervisor"
                      size="x-small"
                      variant="text"
                      data-test="squad-member-supervise"
                      :disabled="writing"
                      @click="supervise(member)"
                    >
                      Make supervisor
                    </VBtn>
                    <VBtn
                      size="x-small"
                      variant="text"
                      color="error"
                      data-test="squad-member-remove"
                      :disabled="writing"
                      @click="removeMember(member)"
                    >
                      Remove
                    </VBtn>
                  </td>
                </tr>
              </tbody>
            </VTable>

            <div
              v-if="canWrite"
              class="d-flex ga-2 align-center mt-3"
              data-test="squad-add"
            >
              <VTextField
                v-model="memberName"
                data-test="squad-member-name"
                label="Bot name or id"
                density="compact"
                hide-details
              />
              <VBtn
                data-test="squad-add-member"
                :disabled="writing"
                @click="addMember"
              >
                Add member
              </VBtn>
            </div>

            <h3 class="text-subtitle-1 mt-6">
              Board
            </h3>
            <VAlert
              v-if="boardError !== ''"
              type="error"
              variant="tonal"
              class="mb-3"
              data-test="squad-board-error"
            >
              {{ boardError }}
            </VAlert>
            <p
              v-else-if="board == null"
              class="text-body-2"
              data-test="squad-board-empty"
            >
              This squad has no board yet.
            </p>
            <template v-else>
              <p
                v-if="board.message !== ''"
                class="text-body-2 text-medium-emphasis"
                data-test="squad-board-message"
              >
                {{ board.message }}
              </p>
              <div
                class="d-flex flex-wrap ga-3 mt-3"
                data-test="squad-board"
              >
                <VCard
                  v-for="column in columns"
                  :key="column.state"
                  variant="outlined"
                  class="flex-grow-1"
                  style="min-width: 14rem"
                  data-test="squad-board-column"
                >
                  <VCardTitle class="text-subtitle-1">
                    {{ column.state }}
                    <span class="text-caption text-medium-emphasis">({{ column.tasks.length }})</span>
                  </VCardTitle>
                  <VCardText>
                    <p
                      v-if="column.tasks.length === 0"
                      class="text-caption text-medium-emphasis"
                    >
                      Nothing here.
                    </p>
                    <div
                      v-for="task in column.tasks"
                      :key="task.id"
                      class="mb-3"
                      data-test="squad-task"
                    >
                      <div class="text-body-2">
                        {{ task.title }}
                      </div>
                      <div class="text-caption text-medium-emphasis">
                        {{ task.owner === '' ? 'unowned' : task.owner }} ·
                        {{ task.priority }}
                        <template v-if="task.needs_verification">
                          · needs verification
                        </template>
                      </div>
                      <div
                        v-if="task.blocker !== ''"
                        class="text-caption text-warning"
                        data-test="squad-task-blocker"
                      >
                        blocked: {{ task.blocker }}
                        <template v-if="task.unblock_owner !== ''">
                          · unblock owner {{ task.unblock_owner }}
                        </template>
                      </div>
                      <div
                        v-if="task.evidence !== ''"
                        class="text-caption"
                        data-test="squad-task-evidence"
                      >
                        evidence: {{ task.evidence }}
                      </div>
                    </div>
                  </VCardText>
                </VCard>
              </div>
            </template>
          </section>
        </template>
      </VCardText>
    </VCard>
  </VContainer>
</template>
