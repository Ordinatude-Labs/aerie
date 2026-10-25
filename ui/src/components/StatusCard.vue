<script setup lang="ts">
import {
  VCard,
  VCardText,
  VList,
  VListItem,
  VListItemSubtitle,
  VListItemTitle,
} from 'vuetify/components'
import type { StatusLine } from '../status'

defineProps<{ lines: StatusLine[] }>()
</script>

<template>
  <VCard
    title="Aerie status"
    variant="tonal"
  >
    <VCardText>
      <VList density="compact">
        <VListItem
          v-for="line in lines"
          :key="line.label"
        >
          <VListItemTitle>{{ line.label }}</VListItemTitle>
          <VListItemSubtitle>{{ line.value }}</VListItemSubtitle>
        </VListItem>
      </VList>
    </VCardText>
  </VCard>
</template>
