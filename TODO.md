# TODO

## Done
- [x] Command line, YAML settings, environment overrides, logs
- [x] Audio extraction, with damaged and truncated videos detected
- [x] Batch processing: concurrency, retries, skip/overwrite, cancellation
- [x] SRT output split by sentence, pause, line length and duration
- [x] TinyASR engine, tested with English
- [x] Docker image and wrapper script

## Next
- [ ] Test with real videos: music, accents, several speakers
- [ ] OpenAI engine. `whisper-1`, its only model with word timestamps, shuts down on 2027-02-26: check what replaces it
      first. Needs splitting for the 25 MB upload limit, and rate limiting.

## Later
- [ ] Test Persian; check mixed Persian and English
- [ ] Automatic language detection (TinyASR includes a detector)
- [ ] Other engines: Groq, Deepgram, AssemblyAI
- [ ] VTT, translation, speaker labels, embedding, watch folder, web interface
