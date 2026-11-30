"""Run native media smoke tests with a local media server."""

import argparse
import json
import os
import subprocess
from functools import partial
from http.server import ThreadingHTTPServer
from pathlib import Path
from tempfile import TemporaryDirectory
from threading import Thread

from media_fixture import MediaRequestHandler, fragmented_vod_fixture, smoke_media_files
from transfer_fixture import TransferHandler, batch_merge_files


ROOT = Path(__file__).resolve().parent.parent
SMOKE_TESTS = (
    'batch_import::tests::imports_real_yt_dlp_shortcuts_and_resolves_the_source',
    'smoke::real_media_queue_and_reopen',
    'smoke::recovers_source_information_from_an_actual_download_without_the_sidecar',
    'smoke::reports_missing_requested_attachments_while_keeping_the_video',
    'smoke::reports_partial_subtitles_by_language_in_persisted_downloads',
    'smoke::recovers_download_attachments_without_refetching_the_video',
    'smoke::automatic_video_selection_keeps_quality_when_remuxing_to_mp4',
    'smoke::named_quality_caps_select_portrait_video_and_merge_its_audio',
    'smoke::format_checks_select_the_readable_fallback_in_preview_and_download',
    'smoke::filters_source_orientation_consistently_in_preview_and_queue',
    'smoke::known_source_access_is_filtered_in_plan_and_queue_only_when_enabled',
    'engine::probe_error_tests::native_filter_checks_latest_source_access_metadata',
    'smoke::selects_source_audio_channels_in_preview_and_download',
    'smoke::copies_aac_into_m4a_without_changing_the_audio',
    'engine::rejects_and_removes_header_only_m4a_before_publication',
    'smoke::reports_real_split_stream_progress_and_merge',
    'smoke::keeps_silent_video_only_when_explicitly_allowed',
    'smoke::soft_subtitle_mp4_and_legacy_copy_keep_captions_and_originals',
    'transcription::tests::converts_recognized_subtitle_to_webvtt',
    'batch_transcription::tests::bilingual_outputs_keep_original_and_timing',
    'history_merge::tests::file_render_survives_verbose_ffmpeg_diagnostics',
    'queue::batch_merge_tests::batch_merge_reuses_finished_video_and_preserves_order_across_reopen',
    'queue::tests::translates_existing_webvtt_to_bilingual_and_reuses_that_variant',
    'queue::tests::translates_and_reopens_the_selected_embedded_subtitle_track',
    'queue::pending_move::tests::failed_transfer_resumes_at_the_copied_byte_after_moving',
    'queue::destinations::tests::missing_destination_waits_while_other_downloads_run_and_resumes_after_restart',
    'queue::network_retry_tests::network_retry_resumes_real_partial_download_after_reopening_the_queue',
    'smoke::fresh_retry_downloads_every_byte_after_a_corrupted_partial',
    'smoke::transfer_resilience_waits_for_retries_and_blocks_incomplete_hls',
    'queue::shutdown_tests::shutdown_resumes_at_the_actual_partial_offset',
    'queue::site_limit_tests::site_throttle_waits_through_reopen_and_recovers_in_order',
    'smoke::native_download_archive_import_export_skip_and_explicit_retry',
    'smoke::portable_source_shortcuts_match_the_download_plan_and_open_the_original_source',
    'smoke::restores_a_failed_link_through_the_updated_site_connection',
    'smoke::batch_details_preserve_source_positions_and_keep_results_after_individual_failure',
    'smoke::download_selection_matches_preview_and_allows_a_corrected_retry',
    'queue::subscription_check::tests::preview_matches_the_real_subscription_scan_without_advancing_it',
)
if os.name != 'nt':
    SMOKE_TESTS += (
        'smoke::selected_source_cover_is_previewed_and_downloaded_through_the_queue',
        'smoke::subscription_orientation_is_hydrated_previewed_and_applied',
    )


class MediaSmokeHandler(MediaRequestHandler):
    def do_POST(self):
        if self.path != '/caption-fixture':
            self.send_error(404)
            return
        try:
            size = int(self.headers['Content-Length'])
            if not 0 < size <= 65536:
                raise ValueError('Invalid fixture request size')
            request = json.loads(self.rfile.read(size))
            source = json.loads(request['messages'][1]['content'])['items']
            translations = {'Hello.': '你好。', '已经是中文。': '已经是中文。'}
            lines = [{'id': cue['id'], 'text': translations[cue['text']]} for cue in source]
        except (TypeError, ValueError, KeyError, IndexError):
            self.send_error(400)
            return
        payload = json.dumps({'choices': [{
            'finish_reason': 'stop', 'message': {'content': json.dumps({'items': lines})},
        }]}).encode('utf-8')
        self.send_response(200)
        self.send_header('Content-Type', 'application/json')
        self.send_header('Content-Length', str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('resources', type=Path, help='Directory containing the tools directory')
    args = parser.parse_args()
    resources = args.resources.resolve()
    suffix = '.exe' if os.name == 'nt' else ''
    ffmpeg = resources / 'tools' / f'ffmpeg{suffix}'
    for executable in (ffmpeg, resources / 'tools' / f'ffprobe{suffix}',
                       resources / 'tools' / 'yt-dlp-runtime' / f'yt-dlp{suffix}'):
        if not executable.is_file():
            parser.error(f'Missing staged media tool: {executable}')

    with TemporaryDirectory(prefix='quickdownload-smoke-media-') as directory:
        handler = partial(MediaSmokeHandler, directory=directory)
        transfer_handler = partial(TransferHandler, directory=directory)
        address = ('127.0.0.1', 0)
        with ThreadingHTTPServer(address, handler) as server, ThreadingHTTPServer(address, transfer_handler) as transfer:
            smoke_media_files(Path(directory), server.server_port, str(ffmpeg))
            fragmented_vod_fixture(Path(directory), str(ffmpeg))
            batch_merge_files(Path(directory), transfer.server_port, str(ffmpeg))
            servers = (server, transfer)
            threads = [Thread(target=fixture.serve_forever, daemon=True) for fixture in servers]
            for fixture, thread in zip(servers, threads):
                fixture.daemon_threads = False
                thread.start()
            try:
                env = dict(os.environ, QD_TEST_RESOURCES=str(resources),
                           QD_TEST_BASE_URL=f'http://127.0.0.1:{server.server_port}',
                           QD_TEST_FIXTURE_MEDIA=str(Path(directory) / 'fixture.mp4'),
                           QD_TRANSFER_TEST_BASE_URL=f'http://127.0.0.1:{transfer.server_port}')
                return subprocess.run(
                    ['cargo', 'test', '--manifest-path', 'src-tauri/Cargo.toml', '--locked', '--',
                     '--ignored', '--exact', *SMOKE_TESTS], cwd=ROOT, env=env,
                ).returncode
            finally:
                for fixture, thread in zip(servers, threads):
                    fixture.shutdown()
                    thread.join()


if __name__ == '__main__':
    raise SystemExit(main())
