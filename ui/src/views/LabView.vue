<script setup lang="ts">
/**
 * The lab page.
 *
 * It reads the loopback `GET /lab` route: every resource with its labels, owner, status,
 * access path, config hash, lock, and whether the dispatcher can refuse work for it. A
 * lock is a booking with an owner and an end, not a fleet hold, and a resource that is not
 * an enrolled machine says so rather than letting a person assume a lock stops a job.
 *
 * The page offers the writes the route supports — lock, unlock, retire, restore — as
 * explicit buttons. A refusal is shown in the hub's own sentence. A vault entry is named
 * by the route and never shown here, because this page cannot read a credential and must
 * not pretend it can.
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
import { createHttpLabClient } from '../api/lab'
import type { LabAction, LabClient, LabSnapshot, LabState } from '../api/lab'
import { apiConfig } from '../api/config'

const props = defineProps<{ client?: LabClient }>()

const config = apiConfig()
const client = ref<LabClient>(
  props.client ?? createHttpLabClient({ baseUrl: config.baseUrl }),
)
const state = ref<LabState | null>(null)
const busy = ref<boolean>(false)
const error = ref<string>('')
const loaded = ref<boolean>(false)
/** The resource whose evidence the route is answering for, if any. */
const selected = ref<string>('')
const owner = ref<string>('')
const ttl = ref<string>('3600')

const resources = computed(() => state.value?.resources ?? [])
const evidence = computed(() => state.value?.evidence ?? [])
const snapshots = computed<LabSnapshot[]>(() => state.value?.snapshots ?? [])
/** True when the hub answered without the snapshots field at all. */
const snapshotsMissing = computed<boolean>(
  () => state.value != null && state.value.snapshots === undefined,
)
const hidden = computed(() => state.value?.hidden === true)

/** Read the inventory, and the evidence of one resource when a name is given. */
async function load(resource?: string): Promise<void> {
  busy.value = true
  error.value = ''
  try {
    const next = await client.value.read(resource)
    state.value = next
    loaded.value = true
    if (resource != null) {
      selected.value = resource
    }
  } catch (error_) {
    error.value = error_ instanceof Error ? error_.message : 'The lab read failed.'
  } finally {
    busy.value = false
  }
}

/** Run one write. The route answers with the lab afterwards, so there is one redraw. */
async function act(action: LabAction): Promise<void> {
  busy.value = true
  error.value = ''
  try {
    state.value = await client.value.act(action)
    loaded.value = true
  } catch (error_) {
    error.value = error_ instanceof Error ? error_.message : 'The lab refused the change.'
  } finally {
    busy.value = false
  }
}

function lock(action: 'lock' | 'unlock', name: string): Promise<void> {
  const seconds = Number(ttl.value)
  return act({
    action,
    name,
    owner: owner.value.trim(),
    ttl_secs: Number.isFinite(seconds) && seconds > 0 ? seconds : 0,
  })
}

function when(unix: number): string {
  if (unix <= 0) {
    return '—'
  }
  return new Date(unix * 1000).toISOString().replace('T', ' ').slice(0, 19)
}

function labelsText(labels: string): string {
  return labels.trim() === '' ? '—' : labels
}

function configText(hash: string): string {
  return hash.trim() === '' ? '—' : hash
}

/** The baseline value a person recorded, or a dash when they recorded none. */
function baselineText(baseline: string): string {
  return baseline.trim() === '' ? '—' : baseline
}

function lockColour(stateName: string): string {
  switch (stateName) {
    case 'held':
      return 'warning'
    case 'stale':
      return 'error'
    default:
      return 'default'
  }
}

/** Whether a lock on this resource would refuse a job at all. */
function refusesWork(resource: LabState['resources'][number]): string {
  if (resource.enforced) {
    return 'A live lock refuses jobs for this machine.'
  }
  return 'A lock on this resource refuses no job: it is not an enrolled machine.'
}

onMounted(() => {
  void load()
})
</script>

<template>
  <VContainer data-test="lab-view">
    <VAlert
      type="info"
      variant="tonal"
      class="mb-4"
    >
      A lab lock is a booking: it names a person, ends by itself, and cancels nothing.
      A fleet hold and a lock are not the same thing.
    </VAlert>

    <VAlert
      v-if="error !== ''"
      type="error"
      variant="tonal"
      class="mb-4"
      data-test="lab-error"
    >
      {{ error }}
    </VAlert>

    <VAlert
      v-if="hidden && state"
      type="warning"
      variant="tonal"
      class="mb-4"
      data-test="lab-hidden"
    >
      {{ state.message }}
    </VAlert>

    <div
      v-if="busy"
      class="d-flex justify-center my-4"
    >
      <VProgressCircular
        indeterminate
        data-test="lab-busy"
      />
    </div>

    <template v-if="loaded">
      <VCard class="mb-4">
        <VCardTitle>Booking</VCardTitle>
        <VCardText>
          <p class="mb-3">
            A lock needs the person who takes it. The end is a lifetime in seconds; the
            route's default is one hour, and a week is the longest.
          </p>
          <div class="d-flex ga-2 align-center flex-wrap">
            <VTextField
              v-model="owner"
              data-test="lab-owner"
              label="Lock owner"
              density="compact"
              autocomplete="off"
            />
            <VTextField
              v-model="ttl"
              data-test="lab-ttl"
              label="Lock seconds"
              type="number"
              density="compact"
            />
          </div>
        </VCardText>
      </VCard>

      <p
        v-if="!hidden && resources.length === 0"
        class="mb-4"
        data-test="lab-empty"
      >
        {{ state?.message || 'The lab is empty; add a resource with `aerie-hub lab add`.' }}
      </p>

      <VCard
        v-if="!hidden && resources.length > 0"
        class="mb-4"
      >
        <VCardTitle>Resources</VCardTitle>
        <VCardText>
          <VTable
            density="compact"
            data-test="lab-resources"
          >
            <thead>
              <tr>
                <th scope="col">Name</th>
                <th scope="col">Kind</th>
                <th scope="col">Labels</th>
                <th scope="col">Owner</th>
                <th scope="col">Status</th>
                <th scope="col">Access path</th>
                <th scope="col">Baseline</th>
                <th scope="col">Config hash</th>
                <th scope="col">Lock</th>
                <th scope="col">Refuses work</th>
                <th scope="col">Gateway</th>
                <th scope="col">Actions</th>
              </tr>
            </thead>
            <tbody>
              <tr
                v-for="resource in resources"
                :key="resource.id"
                data-test="lab-resource"
              >
                <td>{{ resource.name }}</td>
                <td>{{ resource.kind }}</td>
                <td>{{ labelsText(resource.labels) }}</td>
                <td>{{ resource.owner }}</td>
                <td>{{ resource.status }}</td>
                <td>{{ resource.access_path }}</td>
                <td
                  class="text-caption"
                  data-test="lab-baseline"
                >
                  {{ baselineText(resource.snapshot_baseline) }}
                </td>
                <td class="text-caption">
                  {{ configText(resource.config_hash) }}
                </td>
                <td>
                  <VChip
                    :color="lockColour(resource.lock.state)"
                    size="small"
                    data-test="lab-lock-state"
                  >
                    {{ resource.lock.state }}
                  </VChip>
                  <div
                    v-if="resource.lock.owner !== ''"
                    class="text-caption"
                    data-test="lab-lock-owner"
                  >
                    {{ resource.lock.owner }}
                  </div>
                  <div
                    v-if="resource.lock.until > 0"
                    class="text-caption"
                    data-test="lab-lock-until"
                  >
                    {{ when(resource.lock.until) }}
                  </div>
                </td>
                <td
                  class="text-caption"
                  data-test="lab-refuses-work"
                >
                  {{ refusesWork(resource) }}
                </td>
                <td
                  class="text-caption"
                  data-test="lab-gateway"
                >
                  <template v-if="resource.gateway">
                    <span v-if="resource.gateway.configured">
                      {{ resource.gateway.adapter }}
                    </span>
                    <span v-else>{{ resource.gateway.detail }}</span>
                  </template>
                  <span v-else>— (this hub did not say)</span>
                </td>
                <td>
                  <div class="d-flex flex-wrap ga-1">
                    <VBtn
                      size="small"
                      variant="text"
                      data-test="lab-lock"
                      @click="lock('lock', resource.name)"
                    >
                      Lock
                    </VBtn>
                    <VBtn
                      size="small"
                      variant="text"
                      data-test="lab-unlock"
                      @click="lock('unlock', resource.name)"
                    >
                      Unlock
                    </VBtn>
                    <VBtn
                      v-if="resource.status !== 'retired'"
                      size="small"
                      variant="text"
                      data-test="lab-retire"
                      @click="act({ action: 'retire', name: resource.name })"
                    >
                      Retire
                    </VBtn>
                    <VBtn
                      v-if="resource.status !== 'ready'"
                      size="small"
                      variant="text"
                      data-test="lab-restore"
                      @click="act({ action: 'restore', name: resource.name })"
                    >
                      Restore
                    </VBtn>
                    <VBtn
                      size="small"
                      variant="text"
                      data-test="lab-evidence-button"
                      @click="load(resource.name)"
                    >
                      Evidence
                    </VBtn>
                  </div>
                </td>
              </tr>
            </tbody>
          </VTable>
        </VCardText>
      </VCard>

      <VCard
        v-if="!hidden"
        data-test="lab-evidence"
      >
        <VCardTitle>
          Test evidence
          <span
            v-if="selected !== ''"
            class="text-body-2 text-medium-emphasis"
          >· {{ selected }}</span>
        </VCardTitle>
        <VCardText>
          <p v-if="selected === ''">
            Choose a resource to read its evidence. An artefact is a verified file, not
            its content.
          </p>
          <p
            v-else-if="evidence.length === 0"
            data-test="lab-no-evidence"
          >
            No test evidence is recorded for this resource. A record is made with
            <code>aerie-hub lab evidence</code>.
          </p>
          <VTable
            v-else
            density="compact"
          >
            <thead>
              <tr>
                <th scope="col">Recorded</th>
                <th scope="col">Machine</th>
                <th scope="col">Command</th>
                <th scope="col">Operator</th>
                <th scope="col">Artefact</th>
              </tr>
            </thead>
            <tbody>
              <tr
                v-for="row in evidence"
                :key="row.id"
                data-test="lab-evidence-row"
              >
                <td>{{ when(row.at) }}</td>
                <td>{{ row.machine }}</td>
                <td>{{ row.command }}</td>
                <td>{{ row.operator }}</td>
                <td>{{ row.artefact }}</td>
              </tr>
            </tbody>
          </VTable>
        </VCardText>
      </VCard>

      <VCard
        v-if="!hidden"
        class="mt-4"
        data-test="lab-snapshots"
      >
        <VCardTitle>
          Recorded snapshots
          <span
            v-if="selected !== ''"
            class="text-body-2 text-medium-emphasis"
          >· {{ selected }}</span>
        </VCardTitle>
        <VCardText>
          <p class="text-body-2">
            A snapshot here is a record of a label, a hash, and an operator. The route
            takes no snapshot and restores no machine; a baseline is a pointer to one
            record.
          </p>
          <p
            v-if="selected === ''"
            class="text-body-2 text-medium-emphasis"
            data-test="lab-snapshots-unselected"
          >
            Choose a resource to read its snapshot records.
          </p>
          <p
            v-else-if="snapshotsMissing"
            class="text-body-2 text-medium-emphasis"
            data-test="lab-no-snapshot-support"
          >
            This hub answered without snapshot records, so this page cannot tell you
            what has been recorded. It may predate lab snapshots.
          </p>
          <p
            v-else-if="snapshots.length === 0"
            class="text-body-2 text-medium-emphasis"
            data-test="lab-no-snapshots"
          >
            No snapshot is recorded for this resource. A record is made with
            <code>aerie-hub lab snapshot</code>.
          </p>
          <VTable
            v-else
            density="compact"
            data-test="lab-snapshot-table"
          >
            <thead>
              <tr>
                <th scope="col">Label</th>
                <th scope="col">Hash</th>
                <th scope="col">Operator</th>
                <th scope="col">Recorded</th>
                <th scope="col">Baseline</th>
              </tr>
            </thead>
            <tbody>
              <tr
                v-for="snapshot in snapshots"
                :key="snapshot.id"
                data-test="lab-snapshot"
              >
                <td>{{ snapshot.label }}</td>
                <td class="text-caption">
                  {{ configText(snapshot.hash) }}
                </td>
                <td>{{ snapshot.operator }}</td>
                <td>{{ when(snapshot.recorded_at) }}</td>
                <td data-test="lab-snapshot-baseline">
                  <span v-if="snapshot.baseline">
                    baseline
                    <template v-if="snapshot.baseline_at > 0">
                      · {{ when(snapshot.baseline_at) }}
                    </template>
                  </span>
                  <span v-else>—</span>
                </td>
              </tr>
            </tbody>
          </VTable>
        </VCardText>
      </VCard>

      <VBtn
        v-if="props.client == null"
        class="mt-4"
        data-test="lab-refresh"
        @click="load(selected === '' ? undefined : selected)"
      >
        Read again
      </VBtn>
    </template>
  </VContainer>
</template>
