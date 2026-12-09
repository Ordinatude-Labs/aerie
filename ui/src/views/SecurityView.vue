<script setup lang="ts">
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
import type {
  AdminAuditRow,
  AdminClient,
  AdminDesktop,
  AdminJob,
  AdminMachine,
  AdminStatus,
} from '../api/admin'
import { apiConfig } from '../api/config'
import DesktopPanel from '../desktop/DesktopPanel.vue'
import { deriveAlerts, egressCounts, networkedJobs } from '../security/alerts'
import type { AlertSeverity } from '../security/alerts'

const props = defineProps<{ client?: AdminClient }>()

const config = apiConfig()
const tokenInput = ref<string>('')
const client = ref<AdminClient | null>(props.client ?? null)
const status = ref<AdminStatus | null>(null)
const machines = ref<AdminMachine[]>([])
const desktopList = ref<AdminDesktop[]>([])
const jobs = ref<AdminJob[]>([])
const events = ref<AdminAuditRow[]>([])
const busy = ref<boolean>(false)
const error = ref<string>('')
const loaded = ref<boolean>(false)
const desktopMachine = ref<string | null>(null)

const needsKey = computed<boolean>(() => props.client == null && client.value == null)

// The page reads four facts and raises the ones that need a person. The
// derivation lives in one function so the page and its test cannot disagree.
const alerts = computed(() =>
  status.value == null
    ? []
    : deriveAlerts(status.value, machines.value, jobs.value, events.value),
)
const egress = computed(() => egressCounts(jobs.value))
const networked = computed(() => networkedJobs(jobs.value))
const runningJobs = computed(() => jobs.value.filter((job) => job.status === 'running'))

// A client handed in by the parent or a test already has its key, so the page
// reads once it is mounted rather than waiting for a form nobody needs.
onMounted(() => {
  if (props.client != null) {
    void refresh()
  }
})

function signIn(): void {
  const token = tokenInput.value.trim()
  if (token === '') {
    error.value = 'Paste an admin API key first.'
    return
  }
  // The key stays in this component and is never written to storage: a tab left
  // open is the reason the admin surface is read-only in the first place.
  client.value = createHttpAdminClient({ baseUrl: config.baseUrl, token })
  tokenInput.value = ''
  void refresh()
}

async function refresh(): Promise<void> {
  if (client.value == null) {
    return
  }
  busy.value = true
  error.value = ''
  try {
    const [nextStatus, nextMachines, nextJobs, nextEvents, nextDesktops] = await Promise.all([
      client.value.status(),
      client.value.machines(),
      client.value.jobs(),
      client.value.audit(50),
      // The machines table is still worth reading when the desktop list fails,
      // so this read falls back to empty rather than to the error banner.
      client.value.desktops().catch(() => [] as AdminDesktop[]),
    ])
    status.value = nextStatus
    machines.value = nextMachines
    jobs.value = nextJobs
    events.value = nextEvents
    desktopList.value = nextDesktops
    loaded.value = true
  } catch (cause) {
    error.value = cause instanceof Error ? cause.message : 'The read failed.'
  } finally {
    busy.value = false
  }
}

function when(unix: number | null): string {
  if (unix == null) {
    return '—'
  }
  return new Date(unix * 1000).toISOString().replace('T', ' ').slice(0, 19)
}

function short(value: string | null): string {
  if (value == null) {
    return '—'
  }
  return value.slice(0, 8)
}

function liveFor(machineId: string): AdminDesktop | undefined {
  return desktopList.value.find((desktop) => desktop.machine === machineId)
}

function runningFor(machineId: string): number {
  return runningJobs.value.filter((job) => job.machine === machineId).length
}

function chipColor(severity: AlertSeverity): string {
  switch (severity) {
    case 'critical':
      return 'error'
    case 'warning':
      return 'warning'
    default:
      return 'info'
  }
}
</script>

<template>
  <VContainer>
    <VAlert
      type="info"
      variant="tonal"
      class="mb-4"
    >
      This page reads. A pause, a kill switch, or a revocation stays on the
      command line.
    </VAlert>

    <VCard
      v-if="needsKey"
      class="mb-4"
    >
      <VCardTitle>Admin key</VCardTitle>
      <VCardText>
        <p class="mb-3">
          The admin surface needs an API key with the admin role. Issue one with
          <code>aerie-hub apikey new --admin</code>. The key is held in this page
          and nowhere else.
        </p>
        <VTextField
          v-model="tokenInput"
          data-test="admin-key"
          label="Admin API key"
          type="password"
          density="compact"
          @keyup.enter="signIn"
        />
        <VBtn
          data-test="admin-sign-in"
          class="mt-2"
          @click="signIn"
        >
          Read the fleet
        </VBtn>
      </VCardText>
    </VCard>

    <VAlert
      v-if="error !== ''"
      type="error"
      variant="tonal"
      class="mb-4"
      data-test="admin-error"
    >
      {{ error }}
    </VAlert>

    <div
      v-if="busy"
      class="d-flex justify-center my-4"
    >
      <VProgressCircular indeterminate />
    </div>

    <template v-if="loaded">
      <VCard
        class="mb-4"
        data-test="admin-alerts"
      >
        <VCardTitle>Alerts</VCardTitle>
        <VCardText>
          <div
            v-for="alert in alerts"
            :key="alert.id"
            class="d-flex align-center mb-2"
            data-test="admin-alert"
          >
            <VChip
              :color="chipColor(alert.severity)"
              size="small"
              class="mr-3"
            >
              {{ alert.severity }}
            </VChip>
            <div>
              <div>{{ alert.title }}</div>
              <div class="text-caption">
                {{ alert.detail }}<span v-if="alert.machine"> · {{ short(alert.machine) }}</span>
                <span v-if="alert.when"> · {{ when(alert.when) }}</span>
              </div>
            </div>
          </div>
          <div v-if="alerts.length === 0">
            Nothing needs a person.
          </div>
        </VCardText>
      </VCard>

      <VCard
        v-if="status"
        class="mb-4"
        data-test="admin-pause"
      >
        <VCardTitle>Global pause</VCardTitle>
        <VCardText>
          <div v-if="status.fleet_hold">
            Paused: {{ status.fleet_hold.reason }} since
            {{ when(status.fleet_hold.since) }}
          </div>
          <div v-else>
            The fleet is not paused.
          </div>
          <div class="text-caption mt-2">
            The hub dispatches no new work while the fleet is paused. Releasing it
            is a command line act: <code>aerie-hub fleet release</code>.
          </div>
        </VCardText>
      </VCard>

      <VCard
        v-if="status"
        class="mb-4"
      >
        <VCardTitle>Fleet</VCardTitle>
        <VCardText data-test="admin-status">
          <div>version {{ status.version }} (protocol {{ status.protocol }})</div>
          <div>
            machines {{ status.machines.active }} active of
            {{ status.machines.total }}
          </div>
          <div>jobs open {{ status.jobs.open }}</div>
          <div>audit rows {{ status.audit.rows }}</div>
          <div>head {{ short(status.audit.head_hash) }}</div>
          <div v-if="status.fleet_hold">
            fleet hold: {{ status.fleet_hold.reason }} since
            {{ when(status.fleet_hold.since) }}
          </div>
          <div v-else>
            no fleet hold
          </div>
          <div data-test="admin-database">
            database {{ status.database }}
          </div>
          <div
            v-if="status.hub_lease"
            data-test="admin-lease"
          >
            hub lease: epoch {{ status.hub_lease.epoch }}, renewed until
            {{ when(status.hub_lease.expires_at) }}
          </div>
          <div
            v-else
            data-test="admin-lease-none"
          >
            no hub holds the lease
          </div>
          <div
            v-if="status.provider.restart_needed"
            class="text-warning"
            data-test="admin-provider-restart"
          >
            the provider {{ status.provider.stored?.name }} is stored and not in use:
            this hub answers with
            {{ status.provider.running?.model ?? 'no provider' }}. Restart
            <code>aerie-hub serve</code> to use it.
          </div>
          <div
            v-else-if="status.provider.running"
            data-test="admin-provider"
          >
            provider {{ status.provider.running.model }}
          </div>
        </VCardText>
      </VCard>

      <VCard class="mb-4">
        <VCardTitle>Machines</VCardTitle>
        <VCardText>
          <VTable
            density="compact"
            data-test="admin-machines"
          >
            <thead>
              <tr>
                <th scope="col">Machine</th>
                <th scope="col">Host</th>
                <th scope="col">OS</th>
                <th scope="col">Status</th>
                <th scope="col">Hold</th>
                <th scope="col">Integrity</th>
                <th scope="col">Running</th>
                <th scope="col">Desktop</th>
              </tr>
            </thead>
            <tbody>
              <template
                v-for="machine in machines"
                :key="machine.id"
              >
                <tr>
                  <td>{{ short(machine.id) }}</td>
                  <td>{{ machine.hostname }}</td>
                  <td>{{ machine.os }} {{ machine.arch }}</td>
                  <td>{{ machine.status }}</td>
                  <td data-test="machine-hold">
                    {{ machine.held ? machine.held.reason : '—' }}
                  </td>
                  <td data-test="machine-integrity">
                    {{ machine.integrity === '' ? 'none' : short(machine.integrity) }}
                  </td>
                  <td data-test="machine-running">
                    {{ runningFor(machine.id) }}
                  </td>
                  <td>
                    <span
                      v-if="liveFor(machine.id)"
                      data-test="machine-live"
                      class="mr-2"
                    >Live</span>
                    <VBtn
                      size="small"
                      variant="text"
                      data-test="machine-desktop"
                      :disabled="liveFor(machine.id) == null"
                      :title="
                        liveFor(machine.id) == null
                          ? 'The session must be started with aerie-hub desktop open first.'
                          : undefined
                      "
                      @click="desktopMachine = desktopMachine === machine.id ? null : machine.id"
                    >
                      Open desktop
                    </VBtn>
                  </td>
                </tr>
                <tr v-if="desktopMachine === machine.id">
                  <td colspan="8">
                    <DesktopPanel
                      :machine="machine.id"
                      :session="liveFor(machine.id)?.session"
                    />
                  </td>
                </tr>
              </template>
              <tr v-if="machines.length === 0">
                <td colspan="8">
                  No machine is enrolled.
                </td>
              </tr>
            </tbody>
          </VTable>
        </VCardText>
      </VCard>

      <VCard class="mb-4">
        <VCardTitle>Jobs</VCardTitle>
        <VCardText>
          <VTable
            density="compact"
            data-test="admin-jobs"
          >
            <thead>
              <tr>
                <th scope="col">Job</th>
                <th scope="col">Machine</th>
                <th scope="col">Status</th>
                <th scope="col">Risk</th>
                <th scope="col">Network</th>
                <th scope="col">Finished</th>
                <th scope="col">Reason</th>
              </tr>
            </thead>
            <tbody>
              <tr
                v-for="job in jobs"
                :key="job.id"
              >
                <td>{{ short(job.id) }}</td>
                <td>{{ short(job.machine) }}</td>
                <td>{{ job.status }}</td>
                <td>{{ job.risk_class }}</td>
                <td>{{ job.network_policy }}</td>
                <td>{{ when(job.finished_at) }}</td>
                <td>{{ job.reason ?? '—' }}</td>
              </tr>
              <tr v-if="jobs.length === 0">
                <td colspan="7">
                  No job is recorded.
                </td>
              </tr>
            </tbody>
          </VTable>
        </VCardText>
      </VCard>

      <VCard
        class="mb-4"
        data-test="admin-processes"
      >
        <VCardTitle>Process monitor</VCardTitle>
        <VCardText>
          <VTable
            v-if="runningJobs.length > 0"
            density="compact"
          >
            <thead>
              <tr>
                <th scope="col">Job</th>
                <th scope="col">Machine</th>
                <th scope="col">Risk</th>
                <th scope="col">Network</th>
                <th scope="col">Started</th>
              </tr>
            </thead>
            <tbody>
              <tr
                v-for="job in runningJobs"
                :key="job.id"
              >
                <td>{{ short(job.id) }}</td>
                <td>{{ short(job.machine) }}</td>
                <td>{{ job.risk_class }}</td>
                <td>{{ job.network_policy }}</td>
                <td>{{ when(job.started_at) }}</td>
              </tr>
            </tbody>
          </VTable>
          <div v-else>
            No job is running.
          </div>
          <div class="text-caption mt-2">
            A process is stopped from the command line, with
            <code>aerie-hub cancel</code> or the machine stop.
          </div>
        </VCardText>
      </VCard>

      <VCard
        class="mb-4"
        data-test="admin-egress"
      >
        <VCardTitle>Egress monitor</VCardTitle>
        <VCardText>
          <div
            v-for="row in egress"
            :key="row.policy"
            data-test="egress-row"
          >
            {{ row.policy }}: {{ row.count }} job{{ row.count === 1 ? '' : 's' }}
          </div>
          <div v-if="egress.length === 0">
            No job is recorded.
          </div>
          <div
            v-if="networked.length > 0"
            class="mt-2 text-caption"
          >
            {{ networked.length }} recent job{{ networked.length === 1 ? ' was' : 's were' }}
            allowed past the loopback. The hub itself reaches no network except the
            provider it is configured with.
          </div>
        </VCardText>
      </VCard>

      <VCard>
        <VCardTitle>Audit</VCardTitle>
        <VCardText>
          <VTable
            density="compact"
            data-test="admin-audit"
          >
            <thead>
              <tr>
                <th scope="col">When</th>
                <th scope="col">Action</th>
                <th scope="col">Machine</th>
              </tr>
            </thead>
            <tbody>
              <tr
                v-for="event in events"
                :key="event.id"
              >
                <td>{{ when(event.ts) }}</td>
                <td>{{ event.action }}</td>
                <td>{{ short(event.machine) }}</td>
              </tr>
              <tr v-if="events.length === 0">
                <td colspan="3">
                  The audit log is empty.
                </td>
              </tr>
            </tbody>
          </VTable>
        </VCardText>
      </VCard>

      <VBtn
        v-if="props.client == null"
        class="mt-4"
        data-test="admin-refresh"
        @click="refresh"
      >
        Read again
      </VBtn>
    </template>
  </VContainer>
</template>
