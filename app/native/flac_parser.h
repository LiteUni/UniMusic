#ifndef APP_NATIVE_FLAC_PARSER_H_
#define APP_NATIVE_FLAC_PARSER_H_

#import <Foundation/Foundation.h>

BOOL UNIParseFlacFile(NSString *filePath, NSString **outTitle, NSString **outArtist,
                      NSString **outAlbum, NSString **outLyric, NSData **outArtData,
                      NSInteger *outDuration);
BOOL UNISaveArtworkThumbnail(NSData *artData, NSString *artPath);
void UNIExtractStemFallback(NSString *filePath, NSString **ioTitle, NSString **ioArtist);

#endif  // APP_NATIVE_FLAC_PARSER_H_
