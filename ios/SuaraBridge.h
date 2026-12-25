//
//  SuaraBridge.h
//  Suara
//
//  Joins the stream screen to the Rust half (rust/ios): the link to Suara on the PC, which takes
//  this iPad's microphone and says which monitors the PC has. Main thread, except pushPCM.
//

#import <UIKit/UIKit.h>

NS_ASSUME_NONNULL_BEGIN

@interface SuaraBridge : NSObject

/// Whether the microphone goes on by itself when a stream starts. On unless turned off.
@property (class, nonatomic) BOOL micStartsWithStream;

/// `name` is what the host list calls the PC.
- (instancetype)initWithOwner:(UIViewController *)owner host:(NSString *)host hostId:(NSString *)hostId name:(nullable NSString *)name;

/// Looks for Suara on the PC until stopped. Once it is found, asks for its pairing code if need be.
- (void)start;
- (void)stop;

/// Programs on the PC can hear this iPad.
@property (nonatomic, readonly) BOOL ready;
/// Suara on the PC is answering, whether or not the PC can use the sound.
@property (nonatomic, readonly) BOOL linked;
/// One line on what keeps the PC from hearing this iPad. Nil when nothing does, or too early to say.
@property (nonatomic, readonly, nullable) NSString *missing;
/// Called on the main thread when any of these, or the PC's monitors, change.
@property (nonatomic, copy, nullable) void (^changed)(void);

/// Says what is missing and what to do about it, or asks for the pairing code when that is all.
/// `title` and `action` make one more button; without a title there is none.
- (void)explainWithButton:(nullable NSString *)title action:(void (^)(void))action;

/// 48 kHz mono. Any thread.
- (void)pushPCM:(const int16_t *)pcm count:(NSUInteger)count;

/// The button that switches monitors. Hidden unless the PC has more than one.
@property (nonatomic, readonly) UIButton *monitorButton;

@end

NS_ASSUME_NONNULL_END
