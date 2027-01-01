import { computed, onBeforeUnmount, onMounted, shallowRef } from "vue";

export function useWindowZoom(subject = "window") {
    const zoomed = shallowRef(false);

    const zoomLabel = computed(() =>
        zoomed.value
            ? `Restore ${subject} (Esc)`
            : `Zoom ${subject} to full page`,
    );

    const setZoomed = (value: boolean) => {
        zoomed.value = value;
        document.documentElement.classList.toggle("has-zoomed-window", value);
    };

    const onKeydown = (event: KeyboardEvent) => {
        if (event.key === "Escape" && zoomed.value) setZoomed(false);
    };

    onMounted(() => document.addEventListener("keydown", onKeydown));
    onBeforeUnmount(() => {
        document.removeEventListener("keydown", onKeydown);
        setZoomed(false);
    });

    return { zoomed, zoomLabel, setZoomed };
}
