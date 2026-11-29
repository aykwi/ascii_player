use ffmpeg_next as ffmpeg;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    ffmpeg::init()?;

    let path = std::env::args().nth(1).expect("Укажи путь к видео");
    let mut input = ffmpeg::format::input(&path)?;

    let stream = input
        .streams()
        .best(ffmpeg::media::Type::Video)
        .ok_or(ffmpeg::Error::StreamNotFound)?;

    let stream_index = stream.index();

    let context = ffmpeg::codec::context::Context::from_parameters(stream.parameters())?;
    let mut decoder = context.decoder().video()?;

    let mut frame = ffmpeg::util::frame::video::Video::empty();

    for (stream, packet) in input.packets() {
        if stream.index() != stream_index {
            continue;
        }
        decoder.send_packet(&packet)?;
        match decoder.receive_frame(&mut frame) {
            Ok(()) => {
                save_frame(&frame)?;
                println!(
                    "Получен первый кадр: {} x {}",
                    frame.width(),
                    frame.height()
                );
                return Ok(());
            }
            Err(ffmpeg::Error::Other { errno }) if errno == ffmpeg::error::EAGAIN => {}
            Err(error) => return Err(error.into()),
        }
    }
    decoder.send_eof()?;
    decoder.receive_frame(&mut frame)?;
    save_frame(&frame)?;
    println!(
        "Получен первый кадр: {} x {}",
        frame.width(),
        frame.height()
    );
    Ok(())
}

fn save_frame(frame: &ffmpeg::util::frame::video::Video) -> Result<(), Box<dyn std::error::Error>> {
    let width = frame.width();
    let height = frame.height();

    let mut converter = ffmpeg::software::scaling::context::Context::get(
        frame.format(),
        width,
        height,
        ffmpeg::format::Pixel::RGB24,
        width,
        height,
        ffmpeg::software::scaling::flag::Flags::BILINEAR,
    )?;

    let mut rgb = ffmpeg::util::frame::video::Video::empty();
    converter.run(frame, &mut rgb)?;

    let row_bytes = width as usize * 3;
    let mut pixels = Vec::new();

    for row in 0..height as usize {
        let start = row * rgb.stride(0);
        pixels.extend_from_slice(&rgb.data(0)[start..start + row_bytes]);
    }

    image::save_buffer("frame.png", &pixels, width, height, image::ColorType::Rgb8)?;

    Ok(())
}
