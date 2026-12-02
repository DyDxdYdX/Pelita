# Preparing a service

Prepare and rehearse the playlist before Sabbath worship so the operator can focus on the service.

## Build the playlist

1. In **Playlist**, use **New service** to make a service, or **Duplicate service** to reuse last week's order. Select saved services from the menu above the playlist.
2. Select **Text slides** for lyrics, Scripture, or announcements. Give the item a clear title. Put `---` on a line by itself to start each new slide.
3. Use **Import files** to add local images, PDF pages, MP3 tracks, or MP4 videos. Use **Import PowerPoint** for PPTX files. Each deck becomes its own slide item.
4. Select an item and use **Move item up** or **Move item down** to match the order of worship. Use **Edit item** to change its title or text. Pelita saves service changes locally.

For example, place an opening hymn, Scripture reading, announcements, a sermon PDF, and closing hymn in order. Keep a separate text slide ready for a last-minute announcement.

## Install a local songbook

Open **Song library → Songbook packs → Choose pack file** and select a `.pelita-pack`. Review the publisher, version, license and compatibility before choosing **Install pack**. The songs appear in the Song Library and remain available offline.

Before you disable or uninstall a pack, Pelita lists the affected services. You can cancel or continue. Preflight provides **Manage pack**, **Choose replacement**, and **Skip** for unavailable songs. Re-enable the pack or reinstall the original archive to restore its matching variants. [Private pack preparation](../development/phase-3.md#assemble-a-private-local-pack-from-legacy-decks-and-mp3s)

## Prepare songs from the library

1. Open **Song library**. Select a collection or use **All collections**. Enter a title, printed number, or a phrase from searchable lyrics. Check the collection name when two songs share a number.
2. To catalog a song, choose **New song**, enter its title and printed number, and select its collection. Use **New collection** to add a book. Song details can be saved and found before media is ready.
3. Use **New variant** to enter text lyrics, prepare a slide deck, or choose an MP4. For a slide deck, choose a PPTX, images or a PDF, then use **Attach MP3** to pick accompaniment. For an extracted legacy PowerPoint file, first save a trusted copy as PPTX in PowerPoint or LibreOffice Impress. Choose the corresponding MP3 yourself and preview both files when filenames are ambiguous.
4. Choose a variant, check its **Private preview**, and use **Make preferred** if it should open first next time. Video previews are muted. Test the MP3 while projector output is closed and service audio is stopped.
5. Choose **Add to service**. For a different arrangement on a queued item, select it in **Playlist**, open **Song variants**, and choose **Use in this service item**. Run preflight, then use the existing **Take** button.
6. If a manual variant is missing files, use **Relink**, **Regenerate** for a prepared PowerPoint slide, or select another variant. Reinstall a pack to restore its catalog media. To refresh an already queued item after a library repair, open **Song variants** and reapply the repaired version. You can also repair an individual service item from preflight.

## Add accompaniment to lyrics

Select a slide item in **Playlist**, then choose **Attach MP3** below the item controls. Use **Test audio** before projecting when the transport is free. Taking the item starts its accompaniment. Use the audio controls at the bottom to pause, seek, restart, or change volume while advancing slides. **Clear** stops accompaniment.

## Prepare the audio playlist

Open **Audio playlist** and choose **Add tracks** to import one or more MP3s. The list also includes MP3s previously imported as standalone service items. Select a track to play it, move it up or down, or remove it from the service using the buttons below the list. The order saves with the service. Moving a track keeps slides and videos in their existing positions. Attached accompaniment stays with its slide item.

## Check before the service

1. Press **Run preflight**. If **Preflight issues** lists missing media, choose **Regenerate** for missing PPTX slides or **Relink** to replace another missing media file. Use **Skip** to select the next available service item.
2. Select every item and check **Preview**. Test an MP3 and preview any video while preparing; video preview is muted.
3. Confirm the correct projector and test the speakers. Walk through the entire playlist in order, especially transitions between Scripture slides and a sermon PDF.
4. Prepare a fallback: a text slide if a video will not play, or an exported PDF if a PowerPoint file cannot be imported. Keep the original files accessible for recovery.

See [Media support](media-support.md) for accepted files and [Presenting](presenting.md) for live controls.
