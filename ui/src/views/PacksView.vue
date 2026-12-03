<script setup lang="ts">
/**
 * The domain packs page.
 *
 * A domain pack is **data**. It proposes roles, task types with their evidence rules, workspace
 * files, prompts, and checklists, and it grants nothing: it cannot add a capability, change a risk
 * class, or change policy. Installing one is a proposal, and a person approves and then enables it
 * in three separate acts. This page keeps them separate too, and every act is a button a person
 * pressed rather than something a page does on its own.
 *
 * The route is loopback only, so there is no admin key here. A pack is approved at the machine the
 * hub runs on, and the sentence the hub answers a refusal with is shown as it came back.
 */
import { onMounted, ref } from 'vue'
import {
  VAlert,
  VBtn,
  VCard,
  VCardText,
  VCardTitle,
  VChip,
  VContainer,
  VProgressCircular,
} from 'vuetify/components'
import { createHttpPacksClient } from '../api/packs'
import type { InstalledPack, PackAction, PacksClient, ShippedPack } from '../api/packs'
import { apiConfig } from '../api/config'
import PackContents from '../components/PackContents.vue'

const props = defineProps<{ client?: PacksClient }>()

const client = ref<PacksClient>(
  props.client ?? createHttpPacksClient({ baseUrl: apiConfig().baseUrl }),
)
const shipped = ref<ShippedPack[]>([])
const installed = ref<InstalledPack[]>([])
const busy = ref<boolean>(false)
const error = ref<string>('')
const message = ref<string>('')
const loaded = ref<boolean>(false)

/** Loads what the build ships and what is installed. */
async function load(): Promise<void> {
  busy.value = true
  error.value = ''
  try {
    const page = await client.value.list()
    shipped.value = page.built_in
    installed.value = page.packs
    loaded.value = true
  } catch (failure) {
    error.value = failure instanceof Error ? failure.message : 'the packs read failed'
  } finally {
    busy.value = false
  }
}

/** Sends one explicit action, and shows the hub's own sentence for the result or the refusal. */
async function perform(action: PackAction): Promise<void> {
  if (busy.value) {
    return
  }
  busy.value = true
  error.value = ''
  message.value = ''
  try {
    const answer = await client.value.act(action)
    installed.value = answer.packs
    // The shipped list carries an `installed` flag, and the action changed it.
    shipped.value = shipped.value.map((pack) => ({
      ...pack,
      installed: answer.packs.some((row) => row.pack_id === pack.id),
    }))
    message.value = answer.message
  } catch (failure) {
    error.value = failure instanceof Error ? failure.message : 'the pack action was refused'
  } finally {
    busy.value = false
  }
}

/** A chip colour for a row's state: proposed waits, approved is ready, enabled is on. */
function stateColour(pack: InstalledPack): string {
  if (pack.enabled) {
    return 'success'
  }
  return pack.state === 'approved' ? 'info' : 'warning'
}

/** The state a person reads: on, approved, or still a proposal. */
function stateText(pack: InstalledPack): string {
  return pack.enabled ? 'enabled' : pack.state
}

/**
 * Whether a pack is signed.
 *
 * The route sends `signed` when it can. A built-in pack is unsigned by construction;
 * a file pack that carries a key was verified, so its source is the fallback when an
 * older hub omits the field.
 */
function isSigned(pack: ShippedPack | InstalledPack): boolean {
  if (pack.signed != null) {
    return pack.signed
  }
  return pack.source !== 'built-in'
}

/** Where a pack came from, and whether its signature was checked. */
function sourceText(pack: InstalledPack): string {
  if (!isSigned(pack)) {
    return pack.source === 'built-in' ? 'built in, unsigned' : 'unsigned'
  }
  return pack.key_id === '' ? 'signed by an unnamed key' : `signed by key ${pack.key_id}`
}

/** When a row was installed, in the reader's local time. */
function when(unix: number): string {
  return new Date(unix * 1000).toLocaleString()
}

onMounted(load)
</script>

<template>
  <VContainer data-test="packs-view">
    <VCard>
      <VCardTitle>Domain packs</VCardTitle>
      <VCardText>
        <p
          class="text-body-2"
          data-test="packs-note"
        >
          A domain pack is data: it proposes roles, task types with the evidence they require,
          workspace files, prompts, and checklists. <strong>It grants nothing.</strong> It cannot
          add a capability, change a risk class, or change policy, and nothing it says takes effect
          until a person installs, approves, and then enables it. Installing is only a proposal.
        </p>

        <VAlert
          v-if="error !== ''"
          type="error"
          variant="tonal"
          class="mt-3"
          data-test="packs-error"
        >
          {{ error }}
        </VAlert>

        <VAlert
          v-if="message !== ''"
          type="success"
          variant="tonal"
          class="mt-3"
          data-test="packs-message"
        >
          {{ message }}
        </VAlert>

        <VProgressCircular
          v-if="busy"
          indeterminate
          class="mt-3"
          data-test="packs-busy"
        />

        <p
          v-if="loaded && !busy && shipped.length === 0 && installed.length === 0"
          class="mt-3"
          data-test="packs-empty"
        >
          No packs. This build ships none, and none is installed.
        </p>

        <section class="mt-6">
          <h2 class="text-h6">
            This build ships
          </h2>
          <p
            v-if="loaded && shipped.length === 0"
            class="text-body-2 text-medium-emphasis"
            data-test="packs-no-shipped"
          >
            None.
          </p>
          <VCard
            v-for="(pack, index) in shipped"
            :key="pack.id"
            variant="outlined"
            class="mt-3"
            :data-test="`packs-shipped-${index}`"
          >
            <VCardText>
              <div class="d-flex flex-wrap ga-2 align-center">
                <h3 class="text-subtitle-1">
                  {{ pack.name }}
                </h3>
                <span class="text-body-2 text-medium-emphasis">
                  {{ pack.id }} · version {{ pack.version }}
                </span>
                <VChip
                  size="small"
                  :data-signed="String(isSigned(pack))"
                  data-test="packs-shipped-signature"
                >
                  {{ isSigned(pack) ? 'signed' : 'unsigned, built into the hub' }}
                </VChip>
                <VChip
                  size="small"
                  :color="pack.installed ? 'success' : 'default'"
                  data-test="packs-shipped-state"
                >
                  {{ pack.installed ? 'installed' : 'not installed' }}
                </VChip>
                <VBtn
                  v-if="!pack.installed"
                  size="small"
                  variant="tonal"
                  data-test="packs-install"
                  :disabled="busy"
                  @click="perform({ action: 'install', pack: pack.id })"
                >
                  Install
                </VBtn>
                <span
                  v-else
                  class="text-body-2 text-medium-emphasis"
                  data-test="packs-installed-note"
                >
                  Installed. Manage it below.
                </span>
              </div>
              <p
                v-if="pack.description !== ''"
                class="text-body-2 mt-2"
              >
                {{ pack.description }}
              </p>
              <PackContents
                v-if="pack.content != null"
                :content="pack.content"
              />
              <p
                v-else
                class="text-body-2 text-medium-emphasis mt-3"
                data-test="packs-no-content"
              >
                The hub did not send this pack's content.
              </p>
            </VCardText>
          </VCard>
        </section>

        <section class="mt-8">
          <h2 class="text-h6">
            Installed
          </h2>
          <p
            v-if="loaded && installed.length === 0"
            class="text-body-2 text-medium-emphasis"
            data-test="packs-none-installed"
          >
            No pack is installed. Installing one is a proposal: approve and enable it before any of
            its templates are used.
          </p>
          <VCard
            v-for="(pack, index) in installed"
            :key="pack.id"
            variant="outlined"
            class="mt-3"
            :data-test="`packs-installed-${index}`"
          >
            <VCardText>
              <div class="d-flex flex-wrap ga-2 align-center">
                <h3 class="text-subtitle-1">
                  {{ pack.name }}
                </h3>
                <span class="text-body-2 text-medium-emphasis">
                  {{ pack.pack_id }} · version {{ pack.version }}
                </span>
                <VChip
                  size="small"
                  :data-signed="String(isSigned(pack))"
                  data-test="packs-signature"
                >
                  {{ isSigned(pack) ? 'signed' : 'unsigned, built into the hub' }}
                </VChip>
                <VChip
                  size="small"
                  :color="stateColour(pack)"
                  data-test="packs-state"
                >
                  {{ stateText(pack) }}
                </VChip>
              </div>

              <p class="text-body-2 text-medium-emphasis mt-2">
                {{ sourceText(pack) }} · installed {{ when(pack.installed_at) }}
                <template v-if="pack.approved_by != null">
                  · approved by {{ pack.approved_by }}
                </template>
              </p>

              <div class="d-flex flex-wrap ga-2 mt-3">
                <VBtn
                  v-if="pack.state === 'proposed'"
                  size="small"
                  variant="tonal"
                  data-test="packs-approve"
                  :disabled="busy"
                  @click="perform({ action: 'approve', id: pack.id })"
                >
                  Approve
                </VBtn>
                <VBtn
                  v-if="pack.state === 'approved' && !pack.enabled"
                  size="small"
                  variant="tonal"
                  data-test="packs-enable"
                  :disabled="busy"
                  @click="perform({ action: 'enable', id: pack.id })"
                >
                  Enable
                </VBtn>
                <VBtn
                  v-if="pack.enabled"
                  size="small"
                  variant="tonal"
                  data-test="packs-disable"
                  :disabled="busy"
                  @click="perform({ action: 'disable', id: pack.id })"
                >
                  Disable
                </VBtn>
                <VBtn
                  size="small"
                  variant="outlined"
                  color="error"
                  data-test="packs-remove"
                  :disabled="busy"
                  @click="perform({ action: 'remove', id: pack.id })"
                >
                  Remove
                </VBtn>
              </div>

              <PackContents
                v-if="pack.content != null"
                :content="pack.content"
              />
            </VCardText>
          </VCard>
        </section>
      </VCardText>
    </VCard>
  </VContainer>
</template>
