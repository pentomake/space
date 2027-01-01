pub(crate) fn decode(bytes: &[u8]) -> image::ImageResult<image::DynamicImage> {
    image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()?
        .decode()
}
